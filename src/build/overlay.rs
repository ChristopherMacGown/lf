// Embedded overlay filesystem templates for lf init
//
// These files form the base overlay that gets layered onto the Alpine rootfs.
// Static files are identical across all devices; link_mount is generated from
// the DeviceProfile (boot medium + partition layout).

use crate::devices::{BootMedium, DeviceProfile};
use std::fs;
use std::io;
use std::path::Path;

// ── Static file content ────────────────────────────────────────────────────

const FSTAB: &str = "\
# /etc/fstab — embedded SPI-NAND (rootfs mounted by kernel via bootargs)
proc            /proc           proc      defaults  0 0
sysfs           /sys            sysfs     defaults  0 0
devtmpfs        /dev            devtmpfs  defaults  0 0
configfs        /sys/kernel/config configfs defaults 0 0
";

const INITTAB: &str = "\
# /etc/inittab

::sysinit:/sbin/openrc sysinit
::sysinit:/sbin/openrc boot
::wait:/sbin/openrc default

# Serial console (Rockchip FIQ debugger UART)
ttyFIQ0::respawn:/sbin/agetty --autologin root ttyFIQ0 vt100

# Stuff to do for the 3-finger salute
::ctrlaltdel:/sbin/reboot

# Stuff to do before rebooting
::shutdown:/sbin/openrc shutdown
";

const SECURETTY: &str = "ttyFIQ0\n";

fn network_interfaces(ip: &str) -> String {
    format!(
        "\
auto lo
iface lo inet loopback

auto eth0
iface eth0 inet dhcp

auto usb0
iface usb0 inet static
    address {ip}
    netmask 255.255.255.0
"
    )
}

/// Derive the DHCP client IP from the device IP by incrementing the last octet.
fn client_ip(device_ip: &str) -> String {
    let parts: Vec<&str> = device_ip.rsplitn(2, '.').collect();
    if parts.len() == 2 {
        let last: u8 = parts[0].parse().unwrap_or(1);
        format!("{}.{}", parts[1], last.wrapping_add(1))
    } else {
        format!("{device_ip}.2")
    }
}

fn initd_usb_gadget(ip: &str) -> String {
    let client = client_ip(ip);
    format!(
        r#"#!/sbin/openrc-run

start() {{
    ebegin "Starting USB RNDIS Driver"
    /usr/bin/usb_gadget start || true
    /sbin/ifdown usb0 # for some reason this is needed, else the interface is up but have no IP???
    /sbin/ifup usb0
    /sbin/start-stop-daemon -S -b -m --pidfile /run/unudhcpd.pid -- /usr/bin/unudhcpd -i usb0 -s {ip} -c {client}
    eend
}}

stop() {{
    ebegin "Stopping USB RNDIS Driver"
    /sbin/start-stop-daemon -K --pidfile /run/unudhcpd.pid
    /sbin/ifdown usb0
    /usr/bin/usb_gadget stop || true
    eend
}}
"#
    )
}

const INITD_LF_ADBD: &str = r#"#!/sbin/openrc-run

description="ADB daemon (hot-adds to running USB gadget)"

depend() {
    need usb_gadget
    after usb_gadget
}

start() {
    ebegin "Starting ADB daemon"

    USB_GROUP=rockchip
    CONFIGFS_DIR=/sys/kernel/config
    USB_CONFIGFS_DIR=${CONFIGFS_DIR}/usb_gadget/${USB_GROUP}
    USB_FUNCTIONS_DIR=${USB_CONFIGFS_DIR}/functions
    USB_CONFIGS_DIR=${USB_CONFIGFS_DIR}/configs/b.1

    # Create FunctionFS endpoint for ADB
    mkdir -p ${USB_FUNCTIONS_DIR}/ffs.adb
    mkdir -p /dev/usb-ffs/adb
    mountpoint -q /dev/usb-ffs/adb || \
        mount -o uid=2000,gid=2000 -t functionfs adb /dev/usb-ffs/adb

    # Start adbd — it writes USB descriptors to ep0
    start-stop-daemon --start --quiet --background \
        --make-pidfile --pidfile /run/lf-adbd.pid \
        --exec /usr/bin/adbd

    # Wait for adbd to write descriptors (ep1 appears when ready)
    tries=0
    while [ ! -e /dev/usb-ffs/adb/ep1 ] && [ $tries -lt 20 ]; do
        sleep 0.1
        tries=$((tries + 1))
    done

    if [ ! -e /dev/usb-ffs/adb/ep1 ]; then
        ewarn "adbd did not write descriptors, skipping ADB"
        start-stop-daemon --stop --quiet --pidfile /run/lf-adbd.pid 2>/dev/null
        umount /dev/usb-ffs/adb 2>/dev/null
        eend 1
        return 1
    fi

    # Hot-add ADB to running gadget: disconnect, link, reconnect
    UDC=$(cat ${USB_CONFIGFS_DIR}/UDC 2>/dev/null)
    echo "" > ${USB_CONFIGFS_DIR}/UDC 2>/dev/null

    # Find next function slot
    LAST=$(ls -d ${USB_CONFIGS_DIR}/f* 2>/dev/null | wc -l)
    NEXT=$((LAST + 1))
    ln -sf ${USB_FUNCTIONS_DIR}/ffs.adb ${USB_CONFIGS_DIR}/f${NEXT}

    echo "${UDC}" > ${USB_CONFIGFS_DIR}/UDC

    eend 0
}

stop() {
    ebegin "Stopping ADB daemon"
    start-stop-daemon --stop --quiet --pidfile /run/lf-adbd.pid 2>/dev/null
    eend 0
}
"#;

const INITD_LINK_MOUNT: &str = r#"#!/sbin/openrc-run

command="/usr/bin/link_mount start || true"
"#;

const USR_BIN_USB_GADGET: &str = r#"#!/bin/ash
#
# setup configfs for adbd, usb mass storage and MTP....
# For kernel v4.4 usb configfs
#
# Load default env variables from profiles
. /etc/profile

UMS_EN=off
ADB_EN=off
MTP_EN=off
NTB_EN=off
ACM_EN=off
UAC1_EN=off
UAC2_EN=off
UVC_EN=off
RNDIS_EN=off
ECM_EN=on
HID_EN=off

USB_ATTRIBUTE=0x409
USB_GROUP=rockchip
USB_SKELETON=b.1

CONFIGFS_DIR=/sys/kernel/config
USB_CONFIGFS_DIR=${CONFIGFS_DIR}/usb_gadget/${USB_GROUP}
USB_STRINGS_DIR=${USB_CONFIGFS_DIR}/strings/${USB_ATTRIBUTE}
USB_FUNCTIONS_DIR=${USB_CONFIGFS_DIR}/functions
USB_CONFIGS_DIR=${USB_CONFIGFS_DIR}/configs/${USB_SKELETON}

# For VBUS_ALWAYS_ON usb otg is not support ums
# Since the block to ums is always occupated by USB due to no disconneted state
UMS_BLOCK=/userdata/ums_shared.img
UMS_BLOCK_SIZE=0        #unit M
UMS_BLOCK_TYPE=fat
UMS_BLOCK_AUTO_MOUNT=off
UMS_RO=0

UVC_DIR=${USB_FUNCTIONS_DIR}/uvc.gs6/
UVC_STREAMING_DIR=${UVC_DIR}/streaming/
UVC_CONTROL_DIR=${UVC_DIR}/control/
UVC_U_DIR=${UVC_STREAMING_DIR}/uncompressed/u/
UVC_M_DIR=${UVC_STREAMING_DIR}/mjpeg/m/
UVC_F_DIR=${UVC_STREAMING_DIR}/framebased/f/

test_write()
{
        test -e $2 && echo $1 > $2
}

function_init()
{
        mkdir ${USB_FUNCTIONS_DIR}/uac1.gs0
        test_write 1 ${USB_FUNCTIONS_DIR}/uac1.gs0/c_feature_unit
        test_write 1 ${USB_FUNCTIONS_DIR}/uac1.gs0/p_feature_unit
        mkdir ${USB_FUNCTIONS_DIR}/uac2.gs0
        test_write 1 ${USB_FUNCTIONS_DIR}/uac2.gs0/c_feature_unit
        test_write 1 ${USB_FUNCTIONS_DIR}/uac2.gs0/p_feature_unit
        mkdir ${USB_FUNCTIONS_DIR}/ffs.adb
        mkdir ${USB_FUNCTIONS_DIR}/ffs.ntb
        # mkdir ${USB_FUNCTIONS_DIR}/mtp.gs0
        mkdir ${USB_FUNCTIONS_DIR}/rndis.gs0
        mkdir ${USB_FUNCTIONS_DIR}/ecm.gs0
        #write /config/10_usb_gadget/g1/functions/rndis.gs0/wceis 1
        # mkdir ${USB_FUNCTIONS_DIR}/acm.gs6
        # mkdir ${USB_FUNCTIONS_DIR}/mass_storage.0
        mkdir ${USB_FUNCTIONS_DIR}/uvc.gs6
        mkdir ${USB_FUNCTIONS_DIR}/hid.usb0
}

configfs_init()
{
        echo "Debug: configfs_init"
        mkdir /dev/usb-ffs

        mountpoint -q ${CONFIGFS_DIR} || mount -t configfs none ${CONFIGFS_DIR}
        mkdir ${USB_CONFIGFS_DIR} -m 0770
        echo 0x2207 > ${USB_CONFIGFS_DIR}/idVendor
        echo 0x0310 > ${USB_CONFIGFS_DIR}/bcdDevice
        echo 0x0200 > ${USB_CONFIGFS_DIR}/bcdUSB
        mkdir ${USB_STRINGS_DIR}   -m 0770
        SERIAL=`cat /proc/cpuinfo | grep Serial | awk '{print $3}'`
        if [ -z $SERIAL ];then
                SERIAL=0123456789ABCDEF
        fi
        echo $SERIAL > ${USB_STRINGS_DIR}/serialnumber
        echo "rockchip"  > ${USB_STRINGS_DIR}/manufacturer
        echo "rk3xxx"  > ${USB_STRINGS_DIR}/product

        function_init

        mkdir ${USB_CONFIGS_DIR}  -m 0770
        mkdir ${USB_CONFIGS_DIR}/strings/${USB_ATTRIBUTE}  -m 0770

        echo 0x1 > ${USB_CONFIGFS_DIR}/os_desc/b_vendor_code
        echo "MSFT100" > ${USB_CONFIGFS_DIR}/os_desc/qw_sign
        echo 500 > ${USB_CONFIGS_DIR}/MaxPower
        ln -s ${USB_CONFIGS_DIR} ${USB_CONFIGFS_DIR}/os_desc/b.1
}

make_config_string()
{
        tmp=$CONFIG_STRING
        if [ -n "$CONFIG_STRING" ]; then
                CONFIG_STRING=${tmp}_${1}
        else
                CONFIG_STRING=$1
        fi
}

parse_parameter()
{
        # find name and var
        NAME=`echo $1 | awk -F "=" '{print $1}'`
        VAR=`echo $1 | awk -F "=" '{print $2}'`

        case "$NAME" in
                ums_block)
                        UMS_BLOCK=${VAR}
                        ;;
                ums_block_size)
                        if [ ! "$VAR" -gt 0 ] 2>/dev/null ;then
                                echo "$VAR is not a number"
                                exit 1
                        fi
                        UMS_BLOCK_SIZE=${VAR}
                        ;;
                ums_block_type)
                        UMS_BLOCK_TYPE=${VAR}
                        ;;
                ums_block_auto_mount)
                        UMS_BLOCK_AUTO_MOUNT=${VAR}
                        ;;
                ums_ro)
                        if [ "$VAR" != "off" ]; then
                                echo "Set UMS read-only"
                                UMS_RO=1
                        fi
                                UMS_RO=0
                        ;;
        esac
}

parameter_init()
{
        case "$CONFIG_STRING" in
                ums)
                        PID=0x0000
                        ;;
                mtp)
                        PID=0x0001
                        ;;
                adb)
                        PID=0x0006
                        ;;
                mtp_adb | adb_mtp)
                        PID=0x0011
                        ;;
                ums_adb | adb_ums)
                        PID=0x0018
                        ;;
                acm)
                        PID=0x1005
                        ;;
                *)
                        PID=0x0019
        esac
}

use_os_desc()
{
        if [ $MTP_EN = on ];then
                echo "MTP" > ${USB_FUNCTIONS_DIR}/mtp.gs0/os_desc/interface.MTP/compatible_id
                echo 1 > ${USB_CONFIGFS_DIR}/os_desc/use
        fi
}

pre_run_binary()
{
        if [ $ADB_EN = on ];then
                mkdir /dev/usb-ffs/adb -m 0770
                mount -o uid=2000,gid=2000 -t functionfs adb /dev/usb-ffs/adb
                start-stop-daemon --start --quiet --background --exec /usr/bin/adbd
        fi

        if [ $NTB_EN = on ];then
                mkdir /dev/usb-ffs/ntb -m 0770
                mount -o uid=2000,gid=2000 -t functionfs ntb /dev/usb-ffs/ntb
                # Not start app here
        fi

        # Add uvc app here with start-stop-daemon
}

configure_uvc_resolution_yuyv()
{
        W=$1
        H=$2
        DIR=${UVC_U_DIR}/${H}p/
        mkdir ${DIR}
        echo $W > ${DIR}/wWidth
        echo $H > ${DIR}/wHeight
        echo 333333 > ${DIR}/dwDefaultFrameInterval
        echo $((W*H*20)) > ${DIR}/dwMinBitRate
        echo $((W*H*20)) > ${DIR}/dwMaxBitRate
        echo $((W*H*2)) > ${DIR}/dwMaxVideoFrameBufferSize
        echo -e "333333\n666666\n1000000\n2000000" > ${DIR}/dwFrameInterval
}

configure_uvc_resolution_mjpeg()
{
        W=$1
        H=$2
        DIR=${UVC_M_DIR}/${H}p/
        mkdir ${DIR}
        echo $W > ${DIR}/wWidth
        echo $H > ${DIR}/wHeight
        echo 333333 > ${DIR}/dwDefaultFrameInterval
        echo $((W*H*20)) > ${DIR}/dwMinBitRate
        echo $((W*H*20)) > ${DIR}/dwMaxBitRate
        echo $((W*H*2)) > ${DIR}/dwMaxVideoFrameBufferSize
        echo -e "333333\n666666\n1000000\n2000000" > ${DIR}/dwFrameInterval
}

configure_uvc_resolution_h264()
{
        W=$1
        H=$2
        DIR=${UVC_F_DIR}/${H}p/
        mkdir ${DIR}
        echo $W > ${DIR}/wWidth
        echo $H > ${DIR}/wHeight
        echo 333333 > ${DIR}/dwDefaultFrameInterval
        echo $((W*H*10)) > ${DIR}/dwMinBitRate
        echo $((W*H*10)) > ${DIR}/dwMaxBitRate
        #echo $((W*H*2)) > ${DIR}/dwMaxVideoFrameBufferSize
        echo -e "333333\n666666\n1000000\n2000000" > ${DIR}/dwFrameInterval
}

syslink_function()
{
        ln -s ${USB_FUNCTIONS_DIR}/$1 ${USB_CONFIGS_DIR}/f${USB_FUNCTIONS_CNT}
        let USB_FUNCTIONS_CNT=USB_FUNCTIONS_CNT+1
}

bind_functions()
{
        USB_FUNCTIONS_CNT=1

        test $UAC1_EN = on && syslink_function uac1.gs0
        test $UAC2_EN = on && syslink_function uac2.gs0

        if [ $UVC_EN = on ];then
                #echo 3072 > ${UVC_DIR}/streaming_maxpacket
                #echo 1 > ${UVC_DIR}/streaming_bulk

                mkdir ${UVC_CONTROL_DIR}/header/h
                ln -s ${UVC_CONTROL_DIR}/header/h ${UVC_CONTROL_DIR}/class/fs/h
                ln -s ${UVC_CONTROL_DIR}/header/h ${UVC_CONTROL_DIR}/class/ss/h

                ##YUYV support config
                mkdir ${UVC_U_DIR}
                configure_uvc_resolution_yuyv 640 480
                configure_uvc_resolution_yuyv 1280 720

                ##mjpeg support config
                mkdir ${UVC_M_DIR}
                configure_uvc_resolution_mjpeg 640 480
                configure_uvc_resolution_mjpeg 1280 720
                configure_uvc_resolution_mjpeg 1920 1080
                configure_uvc_resolution_mjpeg 2560 1440
                configure_uvc_resolution_mjpeg 2592 1944

                ## h.264 support config
                mkdir ${UVC_F_DIR}
                configure_uvc_resolution_h264 640 480
                configure_uvc_resolution_h264 1280 720
                configure_uvc_resolution_h264 1920 1080

                mkdir ${UVC_STREAMING_DIR}/header/h
                ln -s ${UVC_U_DIR} ${UVC_STREAMING_DIR}/header/h/u
                ln -s ${UVC_M_DIR} ${UVC_STREAMING_DIR}/header/h/m
                ln -s ${UVC_F_DIR} ${UVC_STREAMING_DIR}/header/h/f
                ln -s ${UVC_STREAMING_DIR}/header/h ${UVC_STREAMING_DIR}/class/fs/h
                ln -s ${UVC_STREAMING_DIR}/header/h ${UVC_STREAMING_DIR}/class/hs/h
                ln -s ${UVC_STREAMING_DIR}/header/h ${UVC_STREAMING_DIR}/class/ss/h

                syslink_function uvc.gs6
        fi

        test $RNDIS_EN = on && syslink_function rndis.gs0
        test $ECM_EN = on && syslink_function ecm.gs0
        test $MTP_EN = on && syslink_function mtp.gs0
        test $NTB_EN = on && syslink_function ffs.ntb
        test $ADB_EN = on && syslink_function ffs.adb
        test $ACM_EN = on && syslink_function acm.gs6

        if [ $HID_EN = on ]; then
                echo 1 > /sys/kernel/config/usb_gadget/rockchip/functions/hid.usb0/protocol
                echo 1 > /sys/kernel/config/usb_gadget/rockchip/functions/hid.usb0/subclass
                echo 8 > /sys/kernel/config/usb_gadget/rockchip/functions/hid.usb0/report_length
                echo -ne \\x05\\x01\\x09\\x06\\xa1\\x01\\x05\\x07\\x19\\xe0\\x29\\xe7\\x15\\x00\\x25\\x01\\x75\\x01\\x95\\x08\\x81\\x02\\x95\\x01\\x75\\x08\\x81\\x03\\x95\\x05\\x75\\x01\\x05\\x08\\x19\\x01\\x29\\x05\\x91\\x02\\x95\\x01\\x75\\x03\\x91\\x03\\x95\\x06\\x75\\x08\\x15\\x00\\x25\\x65\\x05\\x07\\x19\\x00\\x29\\x65\\x81\\x00\\xc0 > /sys/kernel/config/usb_gadget/rockchip/functions/hid.usb0/report_desc
                syslink_function hid.usb0
        fi

        if [ $UMS_EN = on ];then
                echo ${UMS_RO} > ${USB_FUNCTIONS_DIR}/mass_storage.0/lun.0/ro
                if [ "$UMS_BLOCK_SIZE" != "0" -a ! -e ${UMS_BLOCK} ]; then
                        dd if=/dev/zero of=${UMS_BLOCK} bs=1M count=${UMS_BLOCK_SIZE}
                        mkfs.${UMS_BLOCK_TYPE} ${UMS_BLOCK}
                        test $? && echo "Warning: failed to mkfs.${UMS_BLOCK_TYPE} ${UMS_BLOCK}"
                fi
                mkdir /mnt/ums -p
                if [ $UMS_BLOCK_AUTO_MOUNT = on ];then
                        mount ${UMS_BLOCK} /mnt/ums
                else
                        echo ${UMS_BLOCK} > ${USB_FUNCTIONS_DIR}/mass_storage.0/lun.0/file
                fi
                syslink_function mass_storage.0
        fi

        echo ${CONFIG_STRING} > ${USB_CONFIGS_DIR}/strings/${USB_ATTRIBUTE}/configuration
}

run_binary()
{
        if [ $MTP_EN = on ];then
                start-stop-daemon --start --quiet --background --exec /usr/bin/mtp-server
        fi
}

program_kill()
{
        P_PID=`ps | grep $1 | grep -v grep | awk '{print $1}'`
        test -z ${P_PID} || kill -9 ${P_PID}
}

usb_device_stop()
{
        echo "none" > ${USB_CONFIGFS_DIR}/UDC
        program_kill adbd
        program_kill mtp-server
        ls ${USB_CONFIGS_DIR} | grep f[0-9] | xargs -I {} rm ${USB_CONFIGS_DIR}/{}
}

case "$1" in
start)
        ifconfig lo up

        parameter_init
#       if [ -z $CONFIG_STRING ]; then
#               echo "$0: no function be selected"
#               exit 0
#       fi
        test -d ${USB_CONFIGFS_DIR} || configfs_init
        use_os_desc
        echo $PID > ${USB_CONFIGFS_DIR}/idProduct
        bind_functions
        pre_run_binary
        sleep 1
        UDC=`ls /sys/class/udc/| awk '{print $1}'`
        echo $UDC > ${USB_CONFIGFS_DIR}/UDC
        run_binary
        ;;
stop)
        usb_device_stop
        ;;
restart|reload)
        # Do restart usb by udev
        echo "USB_FORCE_CHANGED" >> /tmp/.usb_config
        usb_device_stop
        sleep 1
        $0 start
        # Don't forget to clear "USB_FORCE_CHANGED"
        sed -i "/USB_FORCE_CHANGED/d" /tmp/.usb_config
        ;;
*)
        echo "Usage: $0 {start|stop|restart}"
        exit 1
esac

exit 0
"#;

// ── link_mount generation ──────────────────────────────────────────────────

/// Generate the `link_mount` script for a specific device profile.
///
/// The script varies by boot medium:
/// - SPI-NAND: uses /dev/mtdN symlinks, ubifs mounts
/// - SD Card: uses /dev/mmcblk1pN symlinks, ext4 mounts
fn generate_link_mount(device: &DeviceProfile) -> String {
    use std::fmt::Write;
    let bootmedium = match device.boot_medium {
        BootMedium::SpiNand => "spi_nand",
        BootMedium::SdCard => "emmc",
    };

    let fstype = match device.boot_medium {
        BootMedium::SpiNand => "ubifs",
        BootMedium::SdCard => "ext4",
    };

    // Build linkdev() body — create symlinks for each partition
    let mut linkdev_lines = String::new();
    for (i, part) in device.partitions.iter().enumerate() {
        let dev = match device.boot_medium {
            BootMedium::SpiNand => format!("/dev/mtd{i}"),
            BootMedium::SdCard => format!("/dev/mmcblk1p{}", i + 1),
        };
        let _ = writeln!(linkdev_lines, "ln -sf {dev} {}", part.name);
    }

    // Build mount_part calls for oem and userdata
    let mut mount_lines = String::new();
    for part in device.partitions {
        match part.name {
            "oem" => {
                let _ = writeln!(mount_lines, "mount_part oem /oem {fstype} ;");
            }
            "userdata" => {
                let _ = writeln!(mount_lines, "mount_part userdata /userdata {fstype} ;");
            }
            _ => {}
        }
    }

    format!(
        r#"#!/bin/sh
bootmedium={bootmedium}
linkdev(){{
if [ ! -d "/dev/block/by-name" ];then
mkdir -p /dev/block/by-name
cd /dev/block/by-name
{linkdev_lines}fi }}
mount_part(){{
if [ -z "$1" -o -z "$2" -o -z "$3" ];then
        echo "Invalid paramter, exit !!!"
        exit 1
fi
root_dev=$(mountpoint -n /)
root_dev=${{root_dev%% *}}
partname=$1
part_dev=/dev/block/by-name/$1
mountpt=$2
part_fstype=$3
part_realdev=$(realpath $part_dev)
if [ ! -d $mountpt ]; then
        if [ "$mountpt" = "IGNORE" -a "emmc" = "$bootmedium" ];then
                if [ "$root_dev" = "$part_realdev" ];then
                        resize2fs $part_dev
                fi
                return 0;
        else
                echo "${{0}} info: mount point path [$mountpt] not found, skip..."
                return 1;
        fi
fi
if test -h $part_dev; then
case $bootmedium in
        emmc)
                if [ "$root_dev" = "$part_realdev" ];then
                        resize2fs $part_dev
                else
                        e2fsck -y $part_dev
                        mount -t $part_fstype $part_dev $mountpt
                        if [ $? -eq 0 ]; then
                                resize2fs $part_dev
                                tune2fs $part_dev -L $partname
                        else
                                echo "mount $partname error, try to format..."
                                mke2fs -F -L $partname $part_dev  &&                                    tune2fs -c 0 -i 0 $part_dev &&                                     mount -t $part_fstype $part_dev $mountpt
                        fi
                fi
                ;;
        spi_nand|slc_nand)
                if [ $partname = "rootfs" ];then
                        echo "rootfs mount on $root_dev"
                elif [ "$part_fstype" = "ubifs" ]; then
                        part_no=$(echo $part_realdev | grep -oE "[0-9]*$")
                        ubi_dev=/dev/ubi${{part_no}}
                        ubi_vol=${{ubi_dev}}_0
                        mount | grep $ubi_vol
                        if [ $? -eq 0 ];then
                                echo "***********$partname has been mounted***********"
                        else
                                if [ ! -e $ubi_vol ];then
                                        echo "***********$ubi_vol not exist***********"
                                        if [ ! -e $ubi_dev ];then
                                                echo "***********$ubi_dev not exist***********"
                                                ubiattach /dev/ubi_ctrl -m $part_no -d $part_no
                                                if [ $? -ne 0 ];then
                                                        echo "ubiattach $part_realdev error, try to format..."
                                                        ubiformat -y $part_realdev
                                                        ubiattach /dev/ubi_ctrl -m $part_no -d $part_no
                                                fi
                                        fi
                                        ubi_info_dir=/sys/class/ubi/ubi${{part_no}}
                                        avail_eraseblocks=$(cat $ubi_info_dir/avail_eraseblocks)
                                        eraseblock_size=$(cat $ubi_info_dir/eraseblock_size)
                                        echo "try to make volume: $ubi_vol ..."
                                        ubimkvol $ubi_dev -N $partname -s $((avail_eraseblocks*eraseblock_size))
                                fi
                                mount -t $part_fstype $ubi_vol $mountpt
                        fi
                elif [ "$part_fstype" = "squashfs" ]; then
                        part_no=$(echo $part_realdev | grep -oE "[0-9]*$")
                        ubi_dev=/dev/ubi${{part_no}}
                        ubi_vol=${{ubi_dev}}_0
                        ubi_block=/dev/ubiblock${{part_no}}_0
                        mount | grep $ubi_block
                        if [ $? -eq 0 ];then
                                echo "***********$partname has been mounted***********"
                        else
                                if [ ! -e $ubi_block ];then
                                        echo "***********$ubi_block not exist***********"
                                        ubiattach /dev/ubi_ctrl -m $part_no -d $part_no
                                        if [ $? -ne 0 ];then
                                                echo "ubiattach $part_realdev error, return !!!"
                                                echo "Please check the device: $part_realdev"
                                                return 1
                                        fi
                                        ubiblock -c $ubi_vol
                                fi
                                mount -t $part_fstype $ubi_block $mountpt
                        fi
                elif [ "$part_fstype" = "erofs" ]; then
                        part_no=$(echo $part_realdev | grep -oE "[0-9]*$")
                        ubi_dev=/dev/ubi${{part_no}}
                        ubi_vol=${{ubi_dev}}_0
                        ubi_block=/dev/ubiblock${{part_no}}_0
                        mount | grep $ubi_block
                        if [ $? -eq 0 ];then
                                echo "***********$partname has been mounted***********"
                        else
                                if [ ! -e $ubi_block ];then
                                        echo "***********$ubi_block not exist***********"
                                        ubiattach /dev/ubi_ctrl -m $part_no -d $part_no
                                        if [ $? -ne 0 ];then
                                                echo "ubiattach $part_realdev error, return !!!"
                                                echo "Please check the device: $part_realdev"
                                                return 1
                                        fi
                                        ubiblock -c $ubi_vol
                                fi
                                mount -t $part_fstype $ubi_block $mountpt
                        fi
                else
                        echo "Error: wrong filesystem type: $part_fstype, return !!!"
                        return 1
                fi
                ;;
        spi_nor)
                if [ "$root_dev" = "$part_realdev" ];then
                        echo "***********$part_dev has been mounted, skipping***********"
                else
                        echo "mount -t $part_fstype $part_dev $mountpt"
                        mount -t $part_fstype $part_dev $mountpt
                        if [ $? -eq 0 ]; then
                                echo "***********succeed in mounting***********"
                        elif [ "$part_fstype" = "jffs2" ]; then
                                echo "mount $partname error, try to format..."
                                echo "flash_erase -j ${{part_realdev/block/}} 0 0 && mount -t $part_fstype $part_dev $mountpt"
                                flash_erase -j ${{part_realdev/block/}} 0 0 && mount -t $part_fstype $part_dev $mountpt
                        else
                                echo "mount $partname error, skipping! Please check the filesystem."
                        fi
                fi
                ;;
        *)
                echo "Invalid Parameter: Check bootmedium !!!"
                exit 1
                ;;
esac
fi
}}
case $1 in start) linkdev;
mount_part rootfs IGNORE {fstype} ;
{mount_lines};; linkdev) linkdev ;
;; stop) printf stop $0 finished\n ;; *) echo Usage: $0 {{start|stop}} exit 1 ;; esac
"#
    )
}

// ── File writing ───────────────────────────────────────────────────────────

/// An overlay file to write: path relative to overlay root, content, whether it's executable.
struct OverlayFile {
    path: &'static str,
    content: String,
    executable: bool,
}

/// Default USB network IP address for the device.
pub const DEFAULT_IP: &str = "172.16.42.1";

/// Write all overlay files into `overlay_dir`, generating `link_mount` for the given device.
///
/// If `helper_bin` is provided, it is written as `usr/bin/adbd` (the cross-compiled
/// `lf-device-helper` multi-call binary).
pub fn write_overlay(
    overlay_dir: &Path,
    hostname: &str,
    ip: &str,
    device: &DeviceProfile,
    helper_bin: Option<&[u8]>,
) -> io::Result<()> {
    let hostname_content = format!("{hostname}\n");

    let files = [
        OverlayFile {
            path: "etc/hostname",
            content: hostname_content,
            executable: false,
        },
        OverlayFile {
            path: "etc/fstab",
            content: FSTAB.to_string(),
            executable: false,
        },
        OverlayFile {
            path: "etc/inittab",
            content: INITTAB.to_string(),
            executable: false,
        },
        OverlayFile {
            path: "etc/securetty",
            content: SECURETTY.to_string(),
            executable: false,
        },
        OverlayFile {
            path: "etc/network/interfaces",
            content: network_interfaces(ip),
            executable: false,
        },
        OverlayFile {
            path: "etc/init.d/usb_gadget",
            content: initd_usb_gadget(ip),
            executable: true,
        },
        OverlayFile {
            path: "etc/init.d/lf_adbd",
            content: INITD_LF_ADBD.to_string(),
            executable: true,
        },
        OverlayFile {
            path: "etc/init.d/link_mount",
            content: INITD_LINK_MOUNT.to_string(),
            executable: true,
        },
        OverlayFile {
            path: "usr/bin/usb_gadget",
            content: USR_BIN_USB_GADGET.to_string(),
            executable: true,
        },
        OverlayFile {
            path: "usr/bin/link_mount",
            content: generate_link_mount(device),
            executable: true,
        },
    ];

    for f in &files {
        let dest = overlay_dir.join(f.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, &f.content)?;

        #[cfg(unix)]
        if f.executable {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
        }
    }

    // Write cross-compiled helper binary as /usr/bin/adbd (multi-call: adbd + lf-vendor)
    if let Some(bin) = helper_bin {
        let dest = overlay_dir.join("usr/bin/adbd");
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, bin)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
        }
    }

    // Register init scripts with OpenRC runlevels so they actually start.
    let runlevel_symlinks: &[(&str, &str)] = &[
        ("etc/runlevels/boot/syslog", "/etc/init.d/syslog"),
        ("etc/runlevels/default/link_mount", "/etc/init.d/link_mount"),
        ("etc/runlevels/default/networking", "/etc/init.d/networking"),
        ("etc/runlevels/default/usb_gadget", "/etc/init.d/usb_gadget"),
        ("etc/runlevels/default/lf_adbd", "/etc/init.d/lf_adbd"),
        ("etc/runlevels/default/dropbear", "/etc/init.d/dropbear"),
    ];

    for &(path, target) in runlevel_symlinks {
        let dest = overlay_dir.join(path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        // Remove existing symlink/file so we can recreate it
        let _ = fs::remove_file(&dest);
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &dest)?;
        #[cfg(not(unix))]
        fs::write(&dest, target)?;
    }

    Ok(())
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::devices;

    #[test]
    fn link_mount_nand_has_mtd_devices() {
        let dev = devices::get_device("pico-pro-max").expect("known device");
        let script = generate_link_mount(dev);

        assert!(script.contains("bootmedium=spi_nand"));
        assert!(script.contains("ln -sf /dev/mtd0 env"));
        assert!(script.contains("ln -sf /dev/mtd6 rootfs"));
        assert!(script.contains("mount_part oem /oem ubifs"));
        assert!(script.contains("mount_part userdata /userdata ubifs"));
        // Should not contain mmcblk references
        assert!(!script.contains("mmcblk"));
    }

    #[test]
    fn link_mount_sdcard_has_mmcblk_devices() {
        let dev = devices::get_device("pico").expect("known device");
        let script = generate_link_mount(dev);

        assert!(script.contains("bootmedium=emmc"));
        assert!(script.contains("ln -sf /dev/mmcblk1p1 env"));
        assert!(script.contains("ln -sf /dev/mmcblk1p7 rootfs"));
        assert!(script.contains("mount_part oem /oem ext4"));
        assert!(script.contains("mount_part userdata /userdata ext4"));
        // Should not contain mtd references in linkdev
        assert!(!script.contains("ln -sf /dev/mtd"));
    }

    #[test]
    fn link_mount_partition_count_matches_device() {
        for dev in devices::DEVICES {
            let script = generate_link_mount(dev);
            let ln_count = script.matches("ln -sf /dev/").count();
            assert_eq!(
                ln_count,
                dev.partitions.len(),
                "partition count mismatch for {}",
                dev.name
            );
        }
    }

    #[test]
    fn write_overlay_creates_all_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let overlay_dir = dir.path().join("overlay");
        let dev = devices::get_device("pico-pro-max").expect("known device");

        write_overlay(&overlay_dir, "test-project", DEFAULT_IP, dev, None).expect("write_overlay");

        // Check all expected files exist
        assert!(overlay_dir.join("etc/hostname").exists());
        assert!(overlay_dir.join("etc/fstab").exists());
        assert!(overlay_dir.join("etc/inittab").exists());
        assert!(overlay_dir.join("etc/securetty").exists());
        assert!(overlay_dir.join("etc/network/interfaces").exists());
        assert!(overlay_dir.join("etc/init.d/usb_gadget").exists());
        assert!(overlay_dir.join("etc/init.d/link_mount").exists());
        assert!(overlay_dir.join("usr/bin/usb_gadget").exists());
        assert!(overlay_dir.join("usr/bin/link_mount").exists());

        // OpenRC runlevel symlinks must exist (targets are device-absolute paths,
        // so use symlink_metadata — .exists() would follow the dangling link).
        assert!(overlay_dir
            .join("etc/runlevels/boot/syslog")
            .symlink_metadata()
            .is_ok());
        assert!(overlay_dir
            .join("etc/runlevels/default/link_mount")
            .symlink_metadata()
            .is_ok());
        assert!(overlay_dir
            .join("etc/runlevels/default/networking")
            .symlink_metadata()
            .is_ok());
        assert!(overlay_dir
            .join("etc/runlevels/default/usb_gadget")
            .symlink_metadata()
            .is_ok());

        // adbd should NOT be present
        assert!(!overlay_dir.join("usr/bin/adbd").exists());

        // hostname should be project name
        let hostname = fs::read_to_string(overlay_dir.join("etc/hostname")).expect("read");
        assert_eq!(hostname, "test-project\n");
    }

    #[cfg(unix)]
    #[test]
    fn write_overlay_sets_executable_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let overlay_dir = dir.path().join("overlay");
        let dev = devices::get_device("pico-pro-max").expect("known device");

        write_overlay(&overlay_dir, "test-project", DEFAULT_IP, dev, None).expect("write_overlay");

        let executable_files = [
            "etc/init.d/usb_gadget",
            "etc/init.d/link_mount",
            "usr/bin/usb_gadget",
            "usr/bin/link_mount",
        ];

        for path in &executable_files {
            let meta = fs::metadata(overlay_dir.join(path)).expect("metadata");
            let mode = meta.permissions().mode();
            assert!(
                mode & 0o111 != 0,
                "{path} should be executable, got mode {mode:o}"
            );
        }

        // Non-executable files should not have execute bits
        let non_executable = ["etc/hostname", "etc/fstab", "etc/inittab"];
        for path in &non_executable {
            let meta = fs::metadata(overlay_dir.join(path)).expect("metadata");
            let mode = meta.permissions().mode();
            assert!(
                mode & 0o111 == 0,
                "{path} should not be executable, got mode {mode:o}"
            );
        }
    }
}
