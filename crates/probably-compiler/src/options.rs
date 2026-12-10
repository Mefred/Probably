//! Compilation options and inference budget accounting.

use probably_ir::ExecLimits;

#[derive(Clone, Debug)]
pub struct CompileOptions {
    /// 0 = minimal delimiters/keywords, 1 = local identifier repair,
    /// 2 = whole-program repair (default), 3 = bounded candidate evaluation.
    pub inference_level: u8,
    /// Total number of inference units available.  One unit is charged per
    /// repair, symbol search, or candidate evaluation.
    pub inference_budget: u64,
    /// Structural analysis examines at most this many bytes per unit.
    pub max_structural_bytes: usize,
    /// Resource limits for compile-time interpretation.
    pub exec_limits: ExecLimits,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            inference_level: 2,
            inference_budget: 100_000,
            max_structural_bytes: 1024 * 1024,
            exec_limits: ExecLimits::default(),
        }
    }
}

impl CompileOptions {
    pub fn validated(mut self) -> Self {
        self.inference_level = self.inference_level.min(3);
        self.max_structural_bytes = self.max_structural_bytes.max(1);
        self
    }
}

/// Deterministic budget meter.  Running out never fails compilation; it makes
/// inference choose the best already-available deterministic interpretation.
#[derive(Clone, Debug)]
pub struct Budget {
    pub total: u64,
    pub spent: u64,
}

impl Budget {
    pub fn new(total: u64) -> Self {
        Self { total, spent: 0 }
    }

    pub fn charge(&mut self, units: u64) -> bool {
        if self.spent.saturating_add(units) > self.total {
            false
        } else {
            self.spent += units;
            true
        }
    }

    pub fn remaining(&self) -> u64 {
        self.total.saturating_sub(self.spent)
    }

    pub fn exhausted(&self) -> bool {
        self.remaining() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_is_deterministic() {
        let mut b = Budget::new(3);
        assert!(b.charge(2));
        assert!(!b.charge(2));
        assert_eq!(b.spent, 2);
        assert_eq!(b.remaining(), 1);
    }
}
