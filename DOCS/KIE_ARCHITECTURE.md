# KIE — Killer Infrastructure Engine: Architecture Baseline v1.0

Status: approved direction (2027-01-01). v0.1 implemented against a mock
provider; AWS S3 is the first real provider. This document freezes the
architecture; it is not a claim that later stages exist.

## Mission

A native, intelligent, programmable, distributed infrastructure platform
built around the Killer language, with KORE as its high-performance
data-engineering foundation. Not a Terraform copy: define, understand,
deploy, operate and optimize infrastructure in one coherent platform.
No Terraform/Pulumi/CloudFormation runtime dependency. Cloud SDKs and APIs
are legitimate integrations behind the provider trait.

## Principles

- No artificial limitations; enterprise-scale by design.
- No unnecessary dependencies; the core engine is ours.
- No single-cloud limitation: AWS, Azure, GCP, Kubernetes, private, on-prem.
- No blind automation: explainable, validated, recoverable operations.
- No artificial feature exclusions: study existing tools, improve the design.
- Differentiation is demonstrated by architecture and benchmarks, not claims.
  Language-native infrastructure, state, policy and reconciliation already
  exist elsewhere (Pulumi, Crossplane, OpenTofu); we advance on native
  compiler integration and workload-aware intelligence.

## Programs

KIE (engine) · K-IR (typed infra IR) · K-Graph (dependency graph) ·
K-State (versioned state) · K-Plan (predictive planning) · K-Control
(reconciliation) · K-Verify (safety verification) · K-Provider (multi-cloud
providers) · K-Intelligence (workload-aware optimization) · K-Autonomy
(policy-controlled operations).

## Architectural refinements (frozen)

1. Compiler IR and infrastructure IR are separate; declarations lower into
   typed K-IR, never directly into VM bytecode.
2. Providers declare capabilities: operations, update vs replacement rules,
   consistency guarantees, import and dry-run support.
3. Planning is deterministic and explainable: every change has a reason,
   dependency path and risk class. Same inputs render byte-identical plans.
4. Secure execution boundary: narrowly scoped credentials, explicit
   permissions, auditable execution. Secrets never stored plain in state.
5. State migration and compatibility from v0.1: versioned schema, safe
   migrations, future versions refused loudly.

## v0.1 scope (implemented)

`SOURCE/src/v2-rust/killer/src/kie/` — `ir`, `graph`, `plan`, `state`,
`provider`, `policy` modules plus tests, inside the existing crate (no
monolith break). Proof: deterministic dependency-ordered plans, duplicate /
unknown-dependency / cycle rejection, apply-then-noop, drift detection and
correction, delete protection + policy refusal, replace-on-change,
interrupted-apply recovery by re-plan, state round-trip and v1→v2 migration,
import. Mock provider only; no real cloud, no credentials.

Next milestone: AWS S3 provider — one bucket create, drift detect, tags /
versioning update, safe-delete approval, import existing bucket — behind the
same trait, with scoped credentials. Then Killer `system`/`resource` grammar
lowering into K-IR.

## Proof standards

Correctness (lifecycle/state tests), reliability (interrupted deployment and
recovery), security (threat model, scoped credentials), scale (large graphs,
concurrent operations), performance (benchmark vs established tools),
portability (multiple providers), developer experience (compile-time errors,
understandable plans), intelligence (prediction accuracy vs actuals),
operations (recovery, observability, audit), compatibility (import/migration).
No feature is complete until its tests and integration evidence pass.
