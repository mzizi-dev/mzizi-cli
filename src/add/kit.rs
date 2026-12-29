//! `mz add resilience`, `mz add chaos` and `mz add harness`: one word for a node's library,
//! whatever the project is written in. A Rust project gets the crate; a TypeScript or Astro
//! project gets the registry's TypeScript items, which have no framework in them (the harness
//! is the React one). Not registry names: nothing in the registry is called `resilience` or
//! `harness`, and `chaos` is its own TypeScript build.

use super::target::Target;

/// One word and what it installs.
pub struct Kit {
    /// What the user types.
    pub word: &'static str,
    /// The crate, for a Rust project.
    pub krate: &'static str,
    /// Registry items, for a TypeScript project.
    pub tsx: &'static [&'static str],
    /// Whether an Astro project can use the TypeScript items as they are.
    pub astro: bool,
    /// How the crate is used, from its own README.
    pub example: &'static str,
}

const KITS: [Kit; 3] = [
    Kit {
        word: "resilience",
        krate: "mzizi-resilience",
        tsx: &[
            "timeout",
            "retry",
            "circuit-breaker",
            "bulkhead",
            "rate-limiter",
            "fallback-chain",
        ],
        astro: true,
        example: "use mzizi_resilience::breaker::{Breaker, Config};\nlet mut breaker = Breaker::new(Config { failure_threshold: 3, window_ms: 60_000, cooldown_ms: 30_000 })?;\nlet admission = breaker.acquire(now_ms); // then breaker.success(permit) or breaker.failure(now_ms, permit)",
    },
    Kit {
        word: "chaos",
        krate: "mzizi-chaos-engine",
        tsx: &["chaos"],
        astro: true,
        example: "use mzizi_chaos_engine::{Engine, Plan};\nlet mut chaos = Engine::new(Plan { seed: 42, error_rate: 0.2, ..Plan::default() }, \"ci\")?; // refuses production\nlet fault = chaos.next_fault();",
    },
    Kit {
        word: "harness",
        krate: "mzizi-harness",
        tsx: &["mzizi-harness"],
        astro: false,
        example: "use mzizi_harness::{Event, Harness};\nstruct Logs;\nimpl Harness for Logs { fn event(&self, event: &Event<'_>) { /* forward it to your logger */ } }",
    },
];

/// The kit `name` stands for, if it is one.
pub fn find(name: &str) -> Option<&'static Kit> {
    KITS.iter().find(|k| k.word == name)
}

impl Kit {
    /// The types this kit has a build for.
    pub fn types(&self) -> Vec<Target> {
        let mut t = vec![Target::Mzizi, Target::Tsx];
        if self.astro {
            t.push(Target::Astro);
        }
        t
    }
}

/// Where `mz add chaos` puts a starting plan.
pub const PLAN_PATH: &str = "chaos/plan.json";

/// A plan that mixes every fault, for `mz chaos run`.
pub const PLAN: &str = r#"{
  "seed": 42,
  "unreachable_rate": 0.05,
  "timeout_rate": 0.05,
  "error_rate": 0.2,
  "latency_rate": 0.2,
  "latency_min_ms": 100,
  "latency_max_ms": 900,
  "error_statuses": [500, 502, 503],
  "requests": 50,
  "deadline_ms": 10000,
  "recover_ms": 60000,
  "listen": "127.0.0.1:4010"
}
"#;
