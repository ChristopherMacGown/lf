// Native FIT (Flattened Image Tree) image builder — external data format
//
// Builds a FIT image containing a Linux kernel (zImage), device tree blob,
// and a "resource" node (DTB duplicate) matching the Rockchip reference format.
//
// Uses external data format (-E): the FDT structure is a small header with
// data-position/data-size properties, and the actual payloads are appended
// after the FDT, aligned to 2048-byte boundaries. This matches mkimage -E
// output and is required by Rockchip's U-Boot FIT loader.

use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use vm_fdt::FdtWriter;

/// Alignment for external data payloads (matches mkimage -E default for Rockchip).
const DATA_ALIGN: usize = 2048;

/// Placeholder load address for kernel — U-Boot resolves from `kernel_addr_r`.
const PLACEHOLDER_KERNEL_ADDR: u32 = 0xFFFF_FF01;

/// Placeholder load address for FDT — U-Boot resolves from `fdt_addr_r`.
const PLACEHOLDER_FDT_ADDR: u32 = 0xFFFF_FF00;

/// Build a FIT image from kernel and DTB data (external data format).
///
/// Returns a complete FIT blob ready to write as boot.img. The FDT header
/// contains `data-position` and `data-size` properties pointing to kernel
/// and DTB payloads appended after the FDT structure.
pub fn build_fit_image(kernel_data: &[u8], dtb_data: &[u8]) -> Result<Vec<u8>> {
    let kernel_hash: [u8; 32] = Sha256::digest(kernel_data).into();
    let dtb_hash: [u8; 32] = Sha256::digest(dtb_data).into();

    // Pass 1: build FDT with data-position=0 to measure FDT size.
    // Property sizes are fixed (u32), so the FDT size is the same regardless
    // of the data-position value.
    let dummy = build_fit_fdt(
        0,
        dtb_data.len(),
        0,
        kernel_data.len(),
        &kernel_hash,
        &dtb_hash,
    )?;
    let fdt_padded = align_up(dummy.len(), DATA_ALIGN);

    // Calculate external data positions (absolute offsets from FIT start).
    // Reference layout: fdt first, then kernel — matches Rockchip mkimage output.
    let dtb_pos = fdt_padded;
    let kernel_pos = align_up(dtb_pos + dtb_data.len(), DATA_ALIGN);

    // Pass 2: build FDT with real positions
    let fdt = build_fit_fdt(
        kernel_pos,
        kernel_data.len(),
        dtb_pos,
        dtb_data.len(),
        &kernel_hash,
        &dtb_hash,
    )?;
    debug_assert_eq!(
        fdt.len(),
        dummy.len(),
        "FDT size changed between passes ({} vs {}); data-position assumption violated",
        fdt.len(),
        dummy.len()
    );

    // Assemble: FDT + padding + DTB + padding + kernel
    let total_size = kernel_pos + kernel_data.len();
    let mut image = vec![0u8; total_size];
    image[..fdt.len()].copy_from_slice(&fdt);

    // Patch fdt_totalsize to the padded size. Rockchip's U-Boot FIT loader
    // (arch/arm/mach-rockchip/fit.c) computes external data offsets as:
    //   FIT_ALIGN(fdt_totalsize) + (data_position - fdt_totalsize)
    // where FIT_ALIGN rounds to 512 bytes. If fdt_totalsize != fdt_padded,
    // the calculated offset overshoots by the alignment gap, reading garbage.
    // The SDK's mkimage -p 0x1000 avoids this by padding fdt_totalsize to 0x1000.
    // We set fdt_totalsize = fdt_padded so FIT_ALIGN(fdt_padded) == fdt_padded.
    #[allow(clippy::cast_possible_truncation)] // FIT FDT size < 4GB
    image[4..8].copy_from_slice(&(fdt_padded as u32).to_be_bytes());

    image[dtb_pos..dtb_pos + dtb_data.len()].copy_from_slice(dtb_data);
    image[kernel_pos..kernel_pos + kernel_data.len()].copy_from_slice(kernel_data);

    Ok(image)
}

const fn align_up(size: usize, alignment: usize) -> usize {
    size.div_ceil(alignment) * alignment
}

/// Helper to reduce boilerplate — maps `vm_fdt` errors to our Error type.
macro_rules! fdt_try {
    ($expr:expr) => {
        $expr.map_err(|e| Error::Build(format!("FIT: {e}")))
    };
}

/// Build the FDT structure for a FIT image with external data references.
fn build_fit_fdt(
    kernel_pos: usize,
    kernel_size: usize,
    dtb_pos: usize,
    dtb_size: usize,
    kernel_hash: &[u8; 32],
    dtb_hash: &[u8; 32],
) -> Result<Vec<u8>> {
    let mut fdt = fdt_try!(FdtWriter::new())?;

    let root = fdt_try!(fdt.begin_node(""))?;
    fdt_try!(fdt.property_string(
        "description",
        "FIT image with Linux kernel, FDT blob and resource",
    ))?;

    // ── /images ──
    // Node order matches reference: fdt first, kernel second, resource third
    let images = fdt_try!(fdt.begin_node("images"))?;

    // /images/fdt — external data (DTB)
    write_image_node(
        &mut fdt,
        "fdt",
        "Device tree blob",
        "flat_dt",
        None,
        dtb_pos,
        dtb_size,
        dtb_hash,
        Some(PLACEHOLDER_FDT_ADDR),
        None,
    )?;

    // /images/kernel — external data
    write_image_node(
        &mut fdt,
        "kernel",
        "Linux kernel",
        "kernel",
        Some("linux"),
        kernel_pos,
        kernel_size,
        kernel_hash,
        Some(PLACEHOLDER_KERNEL_ADDR),
        Some(PLACEHOLDER_KERNEL_ADDR),
    )?;

    // /images/resource — DTB duplicate (type "multi"), required by Rockchip U-Boot.
    // No load address (reference omits it for resource node).
    write_image_node(
        &mut fdt,
        "resource",
        "Resource (DTB)",
        "multi",
        None,
        dtb_pos,
        dtb_size,
        dtb_hash,
        None,
        None,
    )?;

    fdt_try!(fdt.end_node(images))?;

    // ── /configurations ──
    let configs = fdt_try!(fdt.begin_node("configurations"))?;
    fdt_try!(fdt.property_string("default", "conf"))?;

    let conf = fdt_try!(fdt.begin_node("conf"))?;
    fdt_try!(fdt.property_string("fdt", "fdt"))?;
    fdt_try!(fdt.property_string("kernel", "kernel"))?;
    fdt_try!(fdt.property_string("multi", "resource"))?;
    fdt_try!(fdt.end_node(conf))?;

    fdt_try!(fdt.end_node(configs))?;

    fdt_try!(fdt.end_node(root))?;
    fdt_try!(fdt.finish())
}

/// Write an image node with external data references.
#[allow(clippy::too_many_arguments)]
fn write_image_node(
    fdt: &mut FdtWriter,
    name: &str,
    description: &str,
    img_type: &str,
    os_name: Option<&str>,
    data_pos: usize,
    data_size: usize,
    hash: &[u8; 32],
    load_addr: Option<u32>,
    entry_addr: Option<u32>,
) -> Result<()> {
    let node = fdt_try!(fdt.begin_node(name))?;

    fdt_try!(fdt.property_string("description", description))?;
    fdt_try!(fdt.property_string("type", img_type))?;
    fdt_try!(fdt.property_string("arch", "arm"))?;
    if let Some(os) = os_name {
        fdt_try!(fdt.property_string("os", os))?;
    }
    fdt_try!(fdt.property_string("compression", "none"))?;
    if let Some(addr) = load_addr {
        fdt_try!(fdt.property_u32("load", addr))?;
    }
    if let Some(addr) = entry_addr {
        fdt_try!(fdt.property_u32("entry", addr))?;
    }

    // External data reference (replaces inline "data" property)
    let pos_u32 = u32::try_from(data_pos)
        .map_err(|_| Error::Build(format!("FIT: data-position {data_pos} exceeds u32")))?;
    let size_u32 = u32::try_from(data_size)
        .map_err(|_| Error::Build(format!("FIT: data-size {data_size} exceeds u32")))?;
    fdt_try!(fdt.property_u32("data-position", pos_u32))?;
    fdt_try!(fdt.property_u32("data-size", size_u32))?;

    // Hash subnode
    let hash_node = fdt_try!(fdt.begin_node("hash"))?;
    fdt_try!(fdt.property_string("algo", "sha256"))?;
    fdt_try!(fdt.property("value", hash))?;
    fdt_try!(fdt.end_node(hash_node))?;

    fdt_try!(fdt.end_node(node))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn build_fit_basic_structure() {
        let kernel = b"fake kernel data";
        let dtb = b"fake dtb data";
        let fit = build_fit_image(kernel, dtb).expect("build FIT");

        // FIT images are FDT blobs — magic is 0xd00dfeed big-endian
        assert!(fit.len() > 40);
        assert_eq!(&fit[0..4], &0xd00d_feed_u32.to_be_bytes());
    }

    #[test]
    fn build_fit_external_data_format() {
        let kernel = b"KERNEL_PAYLOAD_DATA_HERE";
        let dtb = b"DTB_PAYLOAD_DATA_HERE";
        let fit = build_fit_image(kernel, dtb).expect("build FIT");

        // External data: payloads should be at aligned offsets, NOT inside the FDT header
        // The FDT header (first ~1KB) should NOT contain the raw payload strings
        let fdt_end = 2048.min(fit.len()); // FDT is well under 2KB
        let fdt_header = String::from_utf8_lossy(&fit[..fdt_end]);
        // The payload data should be OUTSIDE the FDT header region
        assert!(
            !fdt_header.contains("KERNEL_PAYLOAD"),
            "kernel data should not be inline in FDT"
        );

        // But the data SHOULD appear later in the image (external region)
        let full = String::from_utf8_lossy(&fit);
        assert!(full.contains("KERNEL_PAYLOAD_DATA_HERE"));
        assert!(full.contains("DTB_PAYLOAD_DATA_HERE"));
    }

    #[test]
    fn build_fit_data_alignment() {
        let kernel = vec![0xAA; 1000];
        let dtb = vec![0xBB; 500];
        let fit = build_fit_image(&kernel, &dtb).expect("build FIT");

        // Find DTB data (0xBB repeated) — DTB comes first in layout
        let dtb_start = fit
            .windows(500)
            .position(|w| w == dtb.as_slice())
            .expect("DTB data should be in image");

        assert_eq!(
            dtb_start % DATA_ALIGN,
            0,
            "DTB at {dtb_start} not aligned to {DATA_ALIGN}"
        );

        // Find kernel data (0xAA repeated) — kernel comes after DTB
        let kernel_start = fit
            .windows(1000)
            .position(|w| w == kernel.as_slice())
            .expect("kernel data should be in image");

        assert_eq!(
            kernel_start % DATA_ALIGN,
            0,
            "kernel at {kernel_start} not aligned to {DATA_ALIGN}"
        );

        // DTB should come before kernel (matching reference layout)
        assert!(
            dtb_start < kernel_start,
            "DTB ({dtb_start}) should be before kernel ({kernel_start})"
        );
    }

    #[test]
    fn build_fit_contains_sha256() {
        let kernel = b"test kernel";
        let dtb = b"test dtb";
        let fit = build_fit_image(kernel, dtb).expect("build FIT");

        // Verify the SHA-256 hash of the kernel appears in the FIT
        let expected_hash = Sha256::digest(kernel);
        assert!(fit.windows(32).any(|w| w == expected_hash.as_slice()));
    }

    #[test]
    fn build_fit_totalsize_matches_data_start() {
        // Rockchip U-Boot (fit.c) computes data positions as:
        //   FIT_ALIGN(fdt_totalsize) + (data_position - fdt_totalsize)
        // where FIT_ALIGN rounds to 512. If fdt_totalsize != padded size,
        // the read offset overshoots. Verify we patch totalsize correctly.
        let kernel = vec![0xAA; 1000];
        let dtb = vec![0xBB; 500];
        let fit = build_fit_image(&kernel, &dtb).expect("build FIT");

        // fdt_totalsize is bytes 4..8 in big-endian
        let totalsize = u32::from_be_bytes([fit[4], fit[5], fit[6], fit[7]]) as usize;

        // totalsize must be DATA_ALIGN-aligned (and hence 512-aligned)
        assert_eq!(
            totalsize % DATA_ALIGN,
            0,
            "fdt_totalsize {totalsize} not aligned to {DATA_ALIGN}"
        );

        // DTB data must start exactly at totalsize
        let dtb_start = fit
            .windows(500)
            .position(|w| w == dtb.as_slice())
            .expect("DTB in image");
        assert_eq!(
            dtb_start, totalsize,
            "DTB at {dtb_start} but fdt_totalsize is {totalsize}"
        );
    }
}
