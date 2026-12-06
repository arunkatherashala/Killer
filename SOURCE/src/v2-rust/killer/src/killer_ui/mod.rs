//! **killer_ui** — parallel start of phases **A** (patch model), **B** (native window, feature),
//! **C** (operator DAG), **D** (workspace / cluster panels).
//!
//! Roadmap: `SOURCE/docs/KILLER_UI_ENGINE.md`  
//! Related: [`crate::kala_ui`], [`crate::nova_gen`], [`crate::nova_video`].
//! Web parallels (Three.js, React, Angular, Node): see [`web_stack`] and `KILLER_UI_ENGINE.md`.
//!
//! **Core VM surface:** `ui_core_version`, `ui_headless_tick`, `ui_headless_snapshot_json`, `ui_health`, `ui_help`, `ui_native_window` — see [`builtins`].
//!
//! **Parallel lanes + shared contract** (web `kala_ui` vs native `killer_ui`): see `SOURCE/docs/KILLER_UI_ENGINE.md`
//! section *“Parallel lanes — shared contract”* — `UiPatch`, `OperatorGraph`, `HeadlessFrame`, `UiEvent` must stay aligned across backends.

pub mod animation;
pub mod builtins;
pub mod component;
pub mod devtools;
pub mod events;
pub mod framebuffer;
pub mod graph;
pub mod http_panel;
pub mod layout;
pub mod patch;
pub mod reactive;
pub mod render_widgets;
pub mod router;
pub mod runtime_headless;
pub mod runtime_native;
pub mod serialize;
pub mod snapshot;
pub mod style;
pub mod vdom;
pub mod web_stack;
pub mod window_win32;
pub mod workspace;

// Gap-closure modules (phase 3)
pub mod a11y;
pub mod form_validation;
pub mod i18n;

// Gap-closure modules (phase 4 — world-class parity)
pub mod build_pipeline;
pub mod data_fetch; // HTTP client, interceptors, React Query-style cache, Resource
pub mod di; // Angular-style dependency injection container, scopes, modules
pub mod forms; // Reactive forms: FormControl, FormGroup, FormArray, validators
pub mod grid_layout; // Full CSS Grid layout algorithm (tracks, spans, auto-placement)
pub mod observable; // RxJS-like Observable, Subject, BehaviorSubject, operators, EventBus
pub mod ssr; // Server-side rendering → HTML, hydration, streaming, SSG
pub mod template_parser; // KSX/JSX template language → Widget tree compiler
pub mod test_bed; // Component TestBed: render, query, simulate, assert // Tree-shaking, code-splitting, minification, bundle analysis

pub use builtins::{
    builtin_ui_animate, builtin_ui_animate_keyframes, builtin_ui_batch, builtin_ui_component_create,
    builtin_ui_component_register, builtin_ui_computed, builtin_ui_core_version, builtin_ui_dispatch_event,
    builtin_ui_effect, builtin_ui_headless_snapshot_json, builtin_ui_headless_tick, builtin_ui_health, builtin_ui_help,
    builtin_ui_inspect, builtin_ui_layout_compute, builtin_ui_native_window, builtin_ui_navigate, builtin_ui_on_event,
    builtin_ui_perf_snapshot, builtin_ui_render_gallery, builtin_ui_render_screenshot, builtin_ui_route_add,
    builtin_ui_signal_create, builtin_ui_signal_get, builtin_ui_signal_set, builtin_ui_style_set, builtin_ui_theme,
    builtin_ui_vdom_diff, builtin_ui_vdom_patch,
};
pub use http_panel::{killer_ui_health_json, run_headless_panel_server};
pub use snapshot::headless_frame_json;

pub use graph::{CookError, NodeId, OperatorGraph, OperatorKind, OperatorNode};
pub use patch::{UiEvent, UiPatch, UiWindow, Widget};
pub use web_stack::{LayoutHints, UiParadigm};
pub use workspace::{DockRegion, PanelContent, PanelSlot, Workspace};

pub use animation::AnimationController;
pub use component::{ComponentRegistry, ComponentTree};
pub use devtools::{InspectorSnapshot, PerfProfiler};
pub use events::EventDispatcher;
pub use framebuffer::Framebuffer;
pub use layout::LayoutNode;
pub use reactive::ReactiveStore;
pub use render_widgets::RenderTheme;
pub use router::Router;
pub use style::{Style, StyleStore, Theme};
pub use vdom::VNode;

// Phase 3 re-exports
pub use a11y::{A11yTree, AriaProps, AriaRole, FocusManager};
pub use animation::{AnimationSequence, Transform3D, TransformStack};
pub use component::{ErrorBoundary, SlotProjection};
pub use form_validation::{FieldValidator, FormValidator, ValidationRule};
pub use i18n::I18n;
pub use router::{GuardKind, GuardResult, RouteGuard};

// Phase 4 re-exports (world-class parity)
pub use build_pipeline::{
    build, code_split, minify, tree_shake, BuildConfig, BuildTarget, ModuleGraph, ModuleNode, TreeShakeResult,
};
pub use data_fetch::{HttpClient, HttpResponse, Interceptor, QueryClient, Resource, ResourceState};
pub use di::{Container, Module as DiModule, Scope, ServiceValue};
pub use forms::{FormArray, FormControl, FormGroup, ValidationError as FormValidationError, Validators};
pub use grid_layout::{compute_grid, ComputedGridItem, GridAlign, GridDefinition, GridItem, GridPlacement, TrackSize};
pub use observable::{BehaviorSubject, EventBus, Observable, Pipe, StreamEvent, StreamValue, Subject};
pub use ssr::{HeadManager, SsrConfig, SsrRenderer, StaticRoute, StaticSiteGenerator};
pub use template_parser::{compile_template, ksx, ksx_with, parse_template, TemplateContext, TemplateNode};
pub use test_bed::TestHost;

// Phase 5 modules — React/Angular gap closure + 3D/4D/5D engines
pub mod animation3d;
pub mod cli_scaffold;
pub mod component_library;
pub mod dom_bridge;
pub mod engine4d;
pub mod engine5d;
pub mod error_boundary;
pub mod geometry3d;
pub mod material3d;
pub mod physics3d;
pub mod renderer3d;
pub mod scene3d;

// Phase 5 re-exports
pub use animation3d::{AnimProperty, AnimationClip, AnimationMixer, AnimationTrack, Bone, ParticleSystem, Skeleton};
pub use cli_scaffold::{CliCommand, ProjectConfig, ProjectTemplate};
pub use component_library::{MaterialTheme, SnackbarQueue};
pub use dom_bridge::{DomEvent, DomEventData, DomNode, DomNodeBuilder, DomPatch, DomRenderer, HeadlessDom};
pub use engine4d::{Camera4D, Mat5, Mesh4D, Object4D, RotationPlane4D, Vec4};
pub use engine5d::{Mat6, Mesh5D, ProjectionPipeline, RotationPlane5D, Vec5};
pub use error_boundary::{ErrorBoundaryDef, ErrorBoundaryManager, ErrorFallback, RecoveryStrategy, RenderError};
pub use geometry3d::{BufferGeometry, Triangle, Vertex};
pub use material3d::{Material, MaterialBase, ShaderUniform, Texture, TextureData};
pub use physics3d::{AudioSource, ColliderShape, PhysicsWorld, Ray, RayHit, RigidBody};
pub use renderer3d::{LodGroup, MeshInstance, RenderConfig, RenderStats, RenderTarget, ShadowMap};
pub use scene3d::{
    CameraProjection, Color3, LightKind, Mat4, Object3D, Object3DKind, OrbitControls, Quat, Scene, Vec3,
};

// Phase 6 modules — React Suspense/Portals/Context, Angular Pipes, CSS-in-JS, 3D extras
pub mod context;
pub mod controls3d;
pub mod csg3d;
pub mod css_engine;
pub mod gpu_bridge;
pub mod model_loader;
pub mod pipes;
pub mod portal;
pub mod postprocess3d;
pub mod suspense;
pub mod text3d;

// Phase 6 re-exports
pub use context::{ContextDef, ContextProvider, ContextStore, ContextValue};
pub use controls3d::{FirstPersonControls, FlyControls, MapControls, TrackballControls};
pub use csg3d::{csg_intersect, csg_subtract, csg_union, CsgNode, CsgPlane, CsgPolygon};
pub use css_engine::{CssEngine, CssKeyframes, CssProp, MediaQuery, PseudoSelector, StyledComponent};
pub use gpu_bridge::{
    GpuBackend, GpuBuffer, GpuCommand, GpuCommandBuffer, GpuDevice, GpuPipeline, GpuShader, GpuTexture,
};
pub use model_loader::{parse_gltf_json, parse_mtl, parse_obj, GltfScene, ObjGroup, ObjMaterial, ObjModel};
pub use pipes::{PipeRegistry, PipeValue};
pub use portal::{Portal, PortalManager, PortalTarget};
pub use postprocess3d::{ColorGrading, DofConfig, PostProcessPipeline, SsaoConfig};
pub use suspense::{
    ConcurrentScheduler, LazyComponent, LazyRegistry, RenderPriority, ResourceStore, SuspenseBoundary, SuspenseResource,
};
pub use text3d::{BitmapFont, TextAlign, TextGeometryConfig};

// Phase 7 modules — ALL remaining React/Angular/Three.js gap closure
pub mod actions;
pub mod audio3d;
pub mod cdk;
pub mod curves3d;
pub mod defer;
pub mod dnd;
pub mod envmap3d;
pub mod helpers3d;
pub mod ref_system;
pub mod server_components;
pub mod sprite3d;

// Phase 7 re-exports
pub use actions::{ActionDispatcher, FormActionStatus, FormStatus, OptimisticState, ServerAction};
pub use audio3d::{AudioListener, AudioMixEntry, AudioScene, DistanceModel, PositionalAudio};
pub use cdk::{BreakpointObserver, Clipboard, FocusTrap, OverlayConfig, OverlayManager, Platform, VirtualScroll};
pub use curves3d::{CatmullRomCurve, CubicBezier, Curve, LineCurve, QuadraticBezier};
pub use defer::{
    ChangeDetectionStrategy, ChangeDetector, DeferBlock, DeferManager, DeferState, DeferTrigger, ResolverRegistry,
    RouteResolver, SwitchBlock,
};
pub use dnd::{DndManager, DragEvent, DragEventKind, DragItem, DropResult, DropZone, SortableList};
pub use envmap3d::{CubeFace, CubeTexture, ReflectionProbe};
pub use helpers3d::{ArrowHelper, AxesHelper, BoundingBoxHelper, GridHelper, LineSegment, SkeletonHelper};
pub use ref_system::{
    ForwardedRef, ImperativeHandle, Profiler, ProfilerEntry, Ref, RefRegistry, RefValue, RenderPhase, StrictMode,
};
pub use server_components::{
    ComponentEnv, HydrationPriority, HydrationScheduler, HydrationTask, PropValue, RscChunk, RscRenderer,
    ServerComponent,
};
pub use sprite3d::{Fog, InstancedMesh, Sprite};

/// Engine version for saved patches / compatibility (bump when serialization breaks).
pub const KILLER_UI_ENGINE_VERSION: u32 = 2;

/// Integrated engine: **A + C + D** in-tree; **B** via [`runtime_native::run_demo_window`] (stub until `eframe` — see `SOURCE/docs/KILLER_UI_ENGINE.md`).
#[derive(Debug, Clone)]
pub struct KillerUiEngine {
    pub version: u32,
    pub patch: UiPatch,
    pub graph: OperatorGraph,
    pub workspace: Workspace,
}

impl KillerUiEngine {
    pub fn new() -> Self {
        Self {
            version: KILLER_UI_ENGINE_VERSION,
            patch: UiPatch::default(),
            graph: OperatorGraph::default(),
            workspace: Workspace {
                cluster_id: "default".into(),
                panels: vec![],
            },
        }
    }

    /// One-shot demo: populated **A**, **C**, **D**; headless tick syncs graph → patch label.
    pub fn example_parallel() -> Self {
        let mut patch = UiPatch::demo_a();
        let graph = OperatorGraph::demo_c();
        let workspace = Workspace::demo_d();
        runtime_headless::sync_graph_to_patch_label(&graph, &mut patch);
        Self {
            version: KILLER_UI_ENGINE_VERSION,
            patch,
            graph,
            workspace,
        }
    }

    pub fn tick_headless(&self) -> runtime_headless::HeadlessFrame {
        runtime_headless::tick_headless(&self.patch, &self.graph, &self.workspace)
    }
}

impl Default for KillerUiEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod integration_parallel {
    use super::*;

    #[test]
    fn parallel_scaffold_runs() {
        let e = KillerUiEngine::example_parallel();
        let frame = e.tick_headless();
        assert!((frame.cooked_floats["sum"] - 3.0).abs() < 1e-9);
        let lbl = find_cook_label(&e.patch);
        assert!(lbl.contains("3"));
    }

    fn find_cook_label(patch: &UiPatch) -> String {
        for w in &patch.windows {
            if let Some(s) = scan(&w.root) {
                return s;
            }
        }
        String::new()
    }

    fn scan(w: &Widget) -> Option<String> {
        match w {
            Widget::Label { id, text } if id == "cook_lbl" => Some(text.clone()),
            Widget::Column { children, .. } => {
                for c in children {
                    if let Some(s) = scan(c) {
                        return Some(s);
                    }
                }
                None
            }
            _ => None,
        }
    }
}
