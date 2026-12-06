// killer_rcore/src/benchmark/mod.rs
// Benchmarking infrastructure for JIT performance validation
// Week 4: Performance measurement and validation

pub mod harness;
pub mod metrics;
pub mod optimization_harness;
pub mod runner;

pub use harness::BenchmarkHarness;
pub use metrics::{BenchmarkMetrics, LoopType, PerformanceReport};
pub use optimization_harness::{OptimizationComparisonResult, OptimizedBenchmarkHarness};
pub use runner::BenchmarkRunner;
