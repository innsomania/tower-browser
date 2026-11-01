//! Sources of system memory figures.

use crate::policy::SystemMemory;
use sysinfo::{MemoryRefreshKind, System};

/// Provides samples of the system memory.
pub trait SystemMemorySource: Send {
    /// Take a fresh sample of total and available system memory.
    fn sample(&mut self) -> SystemMemory;
}

/// Reads real system memory through `sysinfo` (refreshes memory only).
pub struct SysinfoSource {
    system: Option<System>,
}

impl SysinfoSource {
    /// Create a source; no data is read until [`SystemMemorySource::sample`].
    #[must_use]
    pub fn new() -> Self {
        Self { system: None }
    }
}

impl Default for SysinfoSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemMemorySource for SysinfoSource {
    /// Returns an all-zero sample (treated as Normal pressure) if `sysinfo` cannot
    /// initialise on this platform.
    fn sample(&mut self) -> SystemMemory {
        if self.system.is_none() {
            self.system = System::new().ok();
        }
        let Some(system) = self.system.as_mut() else {
            return SystemMemory {
                total: 0,
                available: 0,
            };
        };
        system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let total = system.total_memory();
        SystemMemory {
            total,
            available: system.available_memory().min(total),
        }
    }
}

/// A source that returns a fixed value, for tests.
#[derive(Clone, Copy, Debug)]
pub struct FixedSource(SystemMemory);

impl FixedSource {
    /// Create a source returning `memory`.
    #[must_use]
    pub fn new(memory: SystemMemory) -> Self {
        Self(memory)
    }

    /// Change the value returned by later samples.
    pub fn set(&mut self, memory: SystemMemory) {
        self.0 = memory;
    }
}

impl SystemMemorySource for FixedSource {
    fn sample(&mut self) -> SystemMemory {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_source_returns_what_is_set() {
        let a = SystemMemory {
            total: 100,
            available: 40,
        };
        let b = SystemMemory {
            total: 200,
            available: 10,
        };
        let mut s = FixedSource::new(a);
        assert_eq!(s.sample(), a);
        s.set(b);
        assert_eq!(s.sample(), b);
        assert_eq!(s.sample(), b);
    }

    #[test]
    fn sysinfo_source_reports_sane_values() {
        let mut s = SysinfoSource::new();
        let m = s.sample();
        assert!(m.total > 0);
        assert!(m.available <= m.total);
        let again = s.sample();
        assert_eq!(again.total, m.total);
    }
}
