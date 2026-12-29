//! Linux kernel/driver capability probe (replaces Windows PawnIO probe).
//! Reports `"available"` when Linux RAPL / `ryzen_smu` / `gpu-helper` power & tuning backends exist.

use std::path::Path;

use crate::gpu_helper;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PawnStatus {
    Available,
    NotInstalled,
    AccessDenied,
}

pub struct PawnIo;

impl PawnIo {
    pub fn probe() -> PawnStatus {
        let has_rapl = Path::new("/sys/class/powercap/intel-rapl:0/energy_uj").exists();
        let has_ryzen_smu = Path::new("/sys/kernel/ryzen_smu_drv/smu_args").exists();
        let has_gpu_helper = gpu_helper::find_gpu_helper().is_some();

        if has_ryzen_smu || has_gpu_helper || has_rapl {
            PawnStatus::Available
        } else {
            PawnStatus::NotInstalled
        }
    }
}
