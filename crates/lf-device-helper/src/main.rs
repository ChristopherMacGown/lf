// Multi-call binary for lf device helpers.
//
// Dispatched on argv[0]:
//   adbd / lf-adbd  → ADB daemon (FunctionFS + shell + file sync)
//   lf-vendor / *    → Vendor storage read/write + reboot

mod adb;
mod error;
mod ffs;
mod vendor;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bin = args[0].rsplit('/').next().unwrap_or(&args[0]);

    match bin {
        "adbd" | "lf-adbd" => adb::daemon::run(),
        _ => vendor::main(&args),
    }
}
