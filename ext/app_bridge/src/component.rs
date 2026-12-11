use std::collections::HashMap;
use std::result::Result::Ok;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use wasmtime::component::{Component, HasSelf, Linker, Resource};
use wasmtime::{Config, Engine, Result, Store, StoreLimitsBuilder, Trap, UpdateDeadline};
use wasmtime_wasi::clocks::WasiClocksView;
use wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Host as MonotonicClockHost;
use wasmtime_wasi::p2::DynPollable;
use wasmtime_wasi::WasiCtxBuilder;

use crate::app_state::AppState;
use crate::types::{
    ActionContext, ActionResponse, AppError, Connection, ErrorCode, TriggerContext,
    ReferenceObject, TriggerEvent, TriggerResponse,
};

// ============================================================================
// WIT version modules
//
// To add a new version:
// 1. Add a new pub mod vN { bindgen!(...) }
// 2. Add impl_conversions!(vN) below
// 3. Add variant to BridgeWrapper enum
// 4. Add to build_linker() and app() functions
// 5. Add arm to each bridge_method! in BridgeWrapper impl
// ============================================================================

pub mod v3 {
    wasmtime::component::bindgen!({
        path: "./wit/v3",
        world: "bridge",
    });
}

pub mod v4 {
    wasmtime::component::bindgen!({
        path: "./wit/v4",
        world: "bridge",
    });
}

pub mod v4_1 {
    wasmtime::component::bindgen!({
        path: "./wit/v4_1",
        world: "bridge",
    });
}

pub mod v5 {
    wasmtime::component::bindgen!({
        path: "./wit/v5",
        world: "bridge",
    });
}
pub mod v6 {
    wasmtime::component::bindgen!({
        path: "./wit/v6",
        world: "bridge",
    });
}

// ============================================================================
// Version conversion macro - generates From impls for a version module
// ============================================================================

macro_rules! impl_error_code_conversion {
    ($v:ident, $($extra_arms:tt)*) => {
        impl From<$v::standout::app::types::ErrorCode> for ErrorCode {
            fn from(c: $v::standout::app::types::ErrorCode) -> Self {
                use $v::standout::app::types::ErrorCode as V;
                match c {
                    V::Unauthenticated => Self::Unauthenticated,
                    V::Forbidden => Self::Forbidden,
                    V::Misconfigured => Self::Misconfigured,
                    V::Unsupported => Self::Unsupported,
                    V::RateLimit => Self::RateLimit,
                    V::Timeout => Self::Timeout,
                    V::Unavailable => Self::Unavailable,
                    V::InternalError => Self::InternalError,
                    V::MalformedResponse => Self::MalformedResponse,
                    V::Other => Self::Other,
                    $($extra_arms)*
                    V::CompleteWorkflow => Self::CompleteWorkflow,
                    V::CompleteParent => Self::CompleteParent,
                }
            }
        }
    };
}

macro_rules! impl_conversions {
    ($v:ident) => {
        // TriggerEvent: version → canonical
        impl From<$v::standout::app::types::TriggerEvent> for TriggerEvent {
            fn from(e: $v::standout::app::types::TriggerEvent) -> Self {
                Self { id: e.id, serialized_data: e.serialized_data }
            }
        }

        // TriggerResponse: version → canonical
        impl From<$v::standout::app::types::TriggerResponse> for TriggerResponse {
            fn from(r: $v::standout::app::types::TriggerResponse) -> Self {
                Self {
                    store: r.store,
                    events: r.events.into_iter().map(Into::into).collect(),
                }
            }
        }

        // ActionResponse: version → canonical
        impl From<$v::standout::app::types::ActionResponse> for ActionResponse {
            fn from(r: $v::standout::app::types::ActionResponse) -> Self {
                Self { serialized_output: r.serialized_output }
            }
        }

        // Connection: canonical → version (for passing to components)
        impl From<&Connection> for $v::standout::app::types::Connection {
            fn from(c: &Connection) -> Self {
                Self {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    serialized_data: c.serialized_data.clone(),
                }
            }
        }

        // TriggerContext: canonical → version
        impl From<&TriggerContext> for $v::standout::app::types::TriggerContext {
            fn from(c: &TriggerContext) -> Self {
                Self {
                    trigger_id: c.trigger_id.clone(),
                    connection: (&c.connection).into(),
                    store: c.store.clone(),
                    serialized_input: c.serialized_input.clone(),
                }
            }
        }

    };
}

macro_rules! impl_app_error_conversion {
    ($v:ident) => {
        impl From<$v::standout::app::types::AppError> for AppError {
            fn from(e: $v::standout::app::types::AppError) -> Self {
                Self {
                    code: e.code.into(),
                    message: e.message,
                }
            }
        }
    };
}

macro_rules! impl_action_context_conversion_basic {
    ($v:ident) => {
        impl From<&ActionContext> for $v::standout::app::types::ActionContext {
            fn from(c: &ActionContext) -> Self {
                Self {
                    action_id: c.action_id.clone(),
                    connection: (&c.connection).into(),
                    serialized_input: c.serialized_input.clone(),
                }
            }
        }
    };
}

macro_rules! impl_action_context_conversion_retry {
    ($v:ident) => {
        impl From<&ActionContext> for $v::standout::app::types::ActionContext {
            fn from(c: &ActionContext) -> Self {
                Self {
                    action_id: c.action_id.clone(),
                    connection: (&c.connection).into(),
                    serialized_input: c.serialized_input.clone(),
                    reference_object: c.reference_object.as_ref().map(Into::into),
                }
            }
        }
    };
}

impl From<v4_1::standout::app::types::ReferenceObject> for ReferenceObject {
    fn from(r: v4_1::standout::app::types::ReferenceObject) -> Self {
        Self {
            reference: r.reference,
            status: r.status,
        }
    }
}

impl From<v5::standout::app::types::ReferenceObject> for ReferenceObject {
    fn from(r: v5::standout::app::types::ReferenceObject) -> Self {
        Self {
            reference: r.reference,
            status: r.status,
        }
    }
}
impl From<v6::standout::app::types::ReferenceObject> for ReferenceObject {
    fn from(r: v6::standout::app::types::ReferenceObject) -> Self {
        Self {
            reference: r.reference,
            status: r.status,
        }
    }
}

impl From<&ReferenceObject> for v4_1::standout::app::types::ReferenceObject {
    fn from(r: &ReferenceObject) -> Self {
        Self {
            reference: r.reference.clone(),
            status: r.status.clone(),
        }
    }
}

impl From<&ReferenceObject> for v5::standout::app::types::ReferenceObject {
    fn from(r: &ReferenceObject) -> Self {
        Self {
            reference: r.reference.clone(),
            status: r.status.clone(),
        }
    }
}
impl From<&ReferenceObject> for v6::standout::app::types::ReferenceObject {
    fn from(r: &ReferenceObject) -> Self {
        Self {
            reference: r.reference.clone(),
            status: r.status.clone(),
        }
    }
}

impl From<&ActionContext> for v6::standout::app::types::ActionSchemaContext {
    fn from(ctx: &ActionContext) -> Self {
        Self {
            action_id: ctx.action_id.clone(), connection: Some((&ctx.connection).into()),
            serialized_input: ctx.serialized_input.clone(), reference_object: ctx.reference_object.as_ref().map(Into::into),
        }
    }
}

impl From<&TriggerContext> for v6::standout::app::types::TriggerSchemaContext {
    fn from(ctx: &TriggerContext) -> Self {
        Self {
            trigger_id: ctx.trigger_id.clone(), connection: Some((&ctx.connection).into()),
            serialized_input: ctx.serialized_input.clone(), store: ctx.store.clone(),
        }
    }
}

// Generate conversions for all supported versions
impl_error_code_conversion!(v3,);
impl_conversions!(v3);
impl_app_error_conversion!(v3);
impl_action_context_conversion_basic!(v3);
impl_error_code_conversion!(v4,);
impl_conversions!(v4);
impl_app_error_conversion!(v4);
impl_action_context_conversion_basic!(v4);
impl_error_code_conversion!(
    v4_1,
    V::RetryWithReference(r) => Self::RetryWithReference(r.into()),
);
impl_conversions!(v4_1);
impl_app_error_conversion!(v4_1);
impl_action_context_conversion_retry!(v4_1);
impl_error_code_conversion!(
    v5,
    V::RetryWithReference(r) => Self::RetryWithReference(r.into()),
);
impl_conversions!(v5);
impl_app_error_conversion!(v5);
impl_action_context_conversion_retry!(v5);
impl_error_code_conversion!(
    v6,
    V::RetryWithReference(r) => Self::RetryWithReference(r.into()),
);
impl_conversions!(v6);
impl_app_error_conversion!(v6);
impl_action_context_conversion_retry!(v6);

// ============================================================================
// BridgeWrapper - unified interface for all component versions
//
// To add vN: add variant BridgeWrapper::VN(vN::Bridge)
// ============================================================================

pub enum BridgeWrapper {
    V3(v3::Bridge),
    V4(v4::Bridge),
    V4_1(v4_1::Bridge),
    V5(v5::Bridge),
    V6(v6::Bridge),
}

impl BridgeWrapper {
    /// Returns the WIT version this component was built against
    pub fn wit_version(&self) -> &'static str {
        match self {
            BridgeWrapper::V3(_) => "3.0.0",
            BridgeWrapper::V4(_) => "4.0.0",
            BridgeWrapper::V4_1(_) => "4.1.0",
            BridgeWrapper::V5(_) => "5.0.0",
            BridgeWrapper::V6(_) => "6.0.0",
        }
    }

    pub fn connections_supported(&self) -> bool {
        matches!(self, BridgeWrapper::V5(_) | BridgeWrapper::V6(_))
    }
}

/// Macro to implement a bridge method that works across all versions.
/// Each version's result is converted to canonical types.
macro_rules! v6_schema_or_run {
    ($b:ident, $store:ident, $ctx:ident, $interface:ident, $method:ident, runtime) => {
        $b.$interface().$method($store, &$ctx.into())?.map(Into::into).map_err(Into::into)
    };
    ($b:ident, $store:ident, $ctx:ident, $interface:ident, $method:ident, schema) => {
        $b.$interface().$method($store, &$ctx.into())?.map_err(AppError::from).and_then(|response| {
            use v6::standout::app::types::SchemaResponse;
            match response {
                SchemaResponse::Complete(json) | SchemaResponse::Partial(json) => Ok(json),
                SchemaResponse::ConnectionRequired => Err(AppError::new(ErrorCode::Misconfigured, "Connection is required")),
            }
        })
    };
}

macro_rules! bridge_method {
    // Simple no-arg method (e.g., trigger_ids, action_ids)
    (fn $name:ident() -> Result<$ok_type:ty> via $interface:ident . $method:ident) => {
        pub fn $name(&self, store: &mut Store<AppState>) -> Result<std::result::Result<$ok_type, AppError>> {
            with_call_limits(store, |store| match self {
                BridgeWrapper::V3(b) => {
                    let r = b.$interface().$method(store)?;
                    Ok(r.map_err(Into::into))
                }
                BridgeWrapper::V4(b) => {
                    let r = b.$interface().$method(store)?;
                    Ok(r.map_err(Into::into))
                }
                BridgeWrapper::V4_1(b) => {
                    let r = b.$interface().$method(store)?;
                    Ok(r.map_err(Into::into))
                }
                BridgeWrapper::V5(b) => {
                    let r = b.$interface().$method(store)?;
                    Ok(r.map_err(Into::into))
                }
                BridgeWrapper::V6(b) => {
                    let r = b.$interface().$method(store)?;
                    Ok(r.map_err(Into::into))
                }
            })
        }
    };
    // Method with TriggerContext
    (fn $name:ident(&TriggerContext) -> Result<$ok_type:ty> via $interface:ident . $method:ident, $mode:ident) => {
        pub fn $name(&self, store: &mut Store<AppState>, ctx: &TriggerContext) -> Result<std::result::Result<$ok_type, AppError>> {
            with_call_limits(store, |store| match self {
                BridgeWrapper::V3(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V4(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V4_1(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V5(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V6(b) => {
                    Ok(v6_schema_or_run!(b, store, ctx, $interface, $method, $mode))
                }
            })
        }
    };
    // Method with ActionContext
    (fn $name:ident(&ActionContext) -> Result<$ok_type:ty> via $interface:ident . $method:ident, $mode:ident) => {
        pub fn $name(&self, store: &mut Store<AppState>, ctx: &ActionContext) -> Result<std::result::Result<$ok_type, AppError>> {
            with_call_limits(store, |store| match self {
                BridgeWrapper::V3(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V4(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V4_1(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V5(b) => {
                    let r = b.$interface().$method(store, &ctx.into())?;
                    Ok(r.map(Into::into).map_err(Into::into))
                }
                BridgeWrapper::V6(b) => {
                    Ok(v6_schema_or_run!(b, store, ctx, $interface, $method, $mode))
                }
            })
        }
    };
}

impl BridgeWrapper {
    // Trigger methods
    bridge_method!(fn call_trigger_ids() -> Result<Vec<String>> via standout_app_triggers . call_trigger_ids);
    bridge_method!(fn call_trigger_input_schema(&TriggerContext) -> Result<String> via standout_app_triggers . call_input_schema, schema);
    bridge_method!(fn call_trigger_output_schema(&TriggerContext) -> Result<String> via standout_app_triggers . call_output_schema, schema);
    bridge_method!(fn call_fetch_events(&TriggerContext) -> Result<TriggerResponse> via standout_app_triggers . call_fetch_events, runtime);

    // Action methods
    bridge_method!(fn call_action_ids() -> Result<Vec<String>> via standout_app_actions . call_action_ids);
    bridge_method!(fn call_action_input_schema(&ActionContext) -> Result<String> via standout_app_actions . call_input_schema, schema);
    bridge_method!(fn call_action_output_schema(&ActionContext) -> Result<String> via standout_app_actions . call_output_schema, schema);
    bridge_method!(fn call_execute(&ActionContext) -> Result<ActionResponse> via standout_app_actions . call_execute, runtime);

    pub fn call_connection_config(
        &self,
        store: &mut Store<AppState>,
    ) -> Result<String> {
        with_call_limits(store, |store| match self {
            BridgeWrapper::V5(b) => {
                b.standout_app_connections().call_connection_config(store)
            }
            BridgeWrapper::V6(b) => {
                b.standout_app_connections().call_connection_config(store)
            }
            _ => unreachable!("call_connection_config requires connections_supported"),
        })
    }
}

// ============================================================================
// Builder functions
// ============================================================================

/// Wall-clock limit for a single component call, including instantiation.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum size of any single guest linear memory.
pub const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_MEMORIES: usize = 16;
const EPOCH_TICK: Duration = Duration::from_millis(10);

/// All components share one engine so a single ticker thread can drive epoch
/// interruption for every store.
pub fn build_engine() -> Result<Engine> {
    static ENGINE: OnceLock<std::result::Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let mut config = Config::new();
            config.epoch_interruption(true);
            let engine = Engine::new(&config).map_err(|e| e.to_string())?;
            let ticker = engine.clone();
            std::thread::Builder::new()
                .name("app_bridge-epoch".into())
                .spawn(move || loop {
                    std::thread::sleep(EPOCH_TICK);
                    ticker.increment_epoch();
                })
                .map_err(|e| e.to_string())?;
            Ok(engine)
        })
        .clone()
        .map_err(wasmtime::Error::msg)
}

/// Runs `call` with a fresh per-call deadline. A store that is entered without
/// going through here traps on its first epoch check, because its epoch
/// deadline is never extended past the current epoch.
pub fn with_call_limits<R>(
    store: &mut Store<AppState>,
    call: impl FnOnce(&mut Store<AppState>) -> Result<R>,
) -> Result<R> {
    store.data_mut().set_call_deadline(Instant::now() + CALL_TIMEOUT);
    store.set_epoch_deadline(1);
    let result = call(store);
    store.data_mut().set_call_deadline(Instant::now());
    store.set_epoch_deadline(0);
    result.map_err(|err| match err.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) => AppError::new(
            ErrorCode::Timeout,
            format!("Component call exceeded {} seconds", CALL_TIMEOUT.as_secs()),
        )
        .into(),
        _ => err,
    })
}

pub fn build_linker(engine: &Engine) -> Result<Linker<AppState>> {
    let mut linker = Linker::<AppState>::new(engine);

    // WASI support (shared by all versions)
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;

    // ---- Version-specific interfaces ----
    // v3: http + environment
    v3::standout::app::http::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v3::standout::app::environment::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;

    // v4: http + environment + file
    v4::standout::app::http::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v4::standout::app::environment::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v4::standout::app::file::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;

    // v4.1: http + environment + file
    v4_1::standout::app::http::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v4_1::standout::app::environment::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v4_1::standout::app::file::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;

    // v5: http + environment + file
    v5::standout::app::http::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v5::standout::app::environment::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v5::standout::app::file::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;

    // v6: http + environment + file
    v6::standout::app::http::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v6::standout::app::environment::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;
    v6::standout::app::file::add_to_linker::<AppState, HasSelf<AppState>>(&mut linker, |s| s)?;

    // Clock subscriptions are where a guest blocks inside the host (e.g. a
    // WASI sleep). Epoch interruption cannot fire there, so cap every
    // subscription at the time left in the current call.
    linker.allow_shadowing(true);
    let mut clock = linker.instance("wasi:clocks/monotonic-clock@0.2.12")?;
    clock.func_wrap(
        "subscribe-duration",
        |mut store: wasmtime::StoreContextMut<'_, AppState>, (duration,): (u64,)| {
            let remaining = store.data().remaining_call_time();
            let duration = duration.min(remaining.as_nanos().try_into().unwrap_or(u64::MAX));
            let pollable: Resource<DynPollable> =
                store.data_mut().clocks().subscribe_duration(duration)?;
            Ok((pollable,))
        },
    )?;
    clock.func_wrap(
        "subscribe-instant",
        |mut store: wasmtime::StoreContextMut<'_, AppState>, (when,): (u64,)| {
            let remaining: u64 = store.data().remaining_call_time().as_nanos().try_into().unwrap_or(u64::MAX);
            let mut clocks = store.data_mut().clocks();
            let latest = clocks.now()?.saturating_add(remaining);
            let pollable: Resource<DynPollable> = clocks.subscribe_instant(when.min(latest))?;
            Ok((pollable,))
        },
    )?;
    linker.allow_shadowing(false);

    Ok(linker)
}

pub fn build_store(engine: &Engine, env_vars: Option<HashMap<String, String>>) -> Store<AppState> {
    let mut builder = WasiCtxBuilder::new();

    if let Some(env_vars) = &env_vars {
        for (key, value) in env_vars {
            builder.env(key, value);
        }
    }

    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_MEMORY_BYTES)
        .memories(MAX_MEMORIES)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(engine, AppState::new(builder.build(), env_vars, limits));
    store.limiter(|state| &mut state.limits);
    store.epoch_deadline_callback(|state| {
        if state.data().call_deadline_passed() {
            Err(Trap::Interrupt.into())
        } else {
            Ok(UpdateDeadline::Continue(1))
        }
    });
    store
}

/// Try to instantiate a WASM component.
/// Attempts versions from newest to oldest until one succeeds.
pub fn app(
    file_path: String,
    engine: Engine,
    store: &mut Store<AppState>,
    linker: Linker<AppState>,
) -> Result<BridgeWrapper> {
    let component = Component::from_file(&engine, &file_path)?;

    // Try versions newest-first. When adding vN, insert at the top.
    match with_call_limits(store, |store| v6::Bridge::instantiate(&mut *store, &component, &linker)) {
        Ok(instance) => return Ok(BridgeWrapper::V6(instance)),
        Err(err) if is_call_limit_error(&err) => return Err(err),
        Err(_) => {}
    }

    // v5 (legacy - has connections interface)
    match with_call_limits(store, |store| v5::Bridge::instantiate(&mut *store, &component, &linker)) {
        Ok(instance) => return Ok(BridgeWrapper::V5(instance)),
        Err(err) if is_call_limit_error(&err) => return Err(err),
        Err(_) => {}
    }

    // v4.1 (has file interface + retry-with-reference)
    match with_call_limits(store, |store| v4_1::Bridge::instantiate(&mut *store, &component, &linker)) {
        Ok(instance) => return Ok(BridgeWrapper::V4_1(instance)),
        Err(err) if is_call_limit_error(&err) => return Err(err),
        Err(_) => {}
    }

    // v4
    match with_call_limits(store, |store| v4::Bridge::instantiate(&mut *store, &component, &linker)) {
        Ok(instance) => return Ok(BridgeWrapper::V4(instance)),
        Err(err) if is_call_limit_error(&err) => return Err(err),
        Err(_) => {}
    }

    // v3 (legacy - no file interface)
    match with_call_limits(store, |store| v3::Bridge::instantiate(&mut *store, &component, &linker)) {
        Ok(instance) => return Ok(BridgeWrapper::V3(instance)),
        Err(err) if is_call_limit_error(&err) => return Err(err),
        Err(_) => {}
    }

    Err(wasmtime::Error::msg(
        "Failed to instantiate component: no compatible WIT version found (tried v6, v5, v4.1, v4, v3)",
    ))
}

fn is_call_limit_error(err: &wasmtime::Error) -> bool {
    err.downcast_ref::<AppError>()
        .is_some_and(|e| matches!(e.code, ErrorCode::Timeout))
        || err.downcast_ref::<Trap>().is_some()
}
