use crate::component::v6::{self, standout::app::types::{ActionSchemaContext, TriggerSchemaContext, SchemaResponse}};
use super::connection::RConnection;
use magnus::{Error, TryConvert, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use wasmtime::Store;

use crate::app_state::AppState;
use crate::component::{app, build_engine, build_linker, build_store, BridgeWrapper};
use crate::error_mapping::runtime_error;
use crate::types::{ActionContext, ActionResponse, AppError, ErrorCode, TriggerContext, TriggerResponse};
use super::{
    action_context::RActionContext,
    action_response::RActionResponse,
    trigger_context::RTriggerContext,
    trigger_response::RTriggerResponse,
};

#[derive(Default)]
pub struct RApp {
    component_path: String,
    instance: RefCell<Option<BridgeWrapper>>,
    store: RefCell<Option<Store<AppState>>>,
}

#[derive(Default)]
#[magnus::wrap(class = "AppBridge::App")]
pub struct MutRApp(RefCell<RApp>);

impl MutRApp {
    /// Returns the WIT version this component was built against (e.g., "3.0.0", "4.0.0")
    pub fn wit_version(&self) -> Result<String, Error> {
        let binding = self.0.borrow();
        let instance = binding.instance.borrow();

        if let Some(instance) = &*instance {
            Ok(instance.wit_version().to_string())
        } else {
            Err(runtime_error("App not initialized"))
        }
    }

    pub fn connections_supported(&self) -> Result<bool, Error> {
        let binding = self.0.borrow();
        let instance = binding.instance.borrow();

        if let Some(instance) = &*instance {
            Ok(instance.connections_supported())
        } else {
            Err(runtime_error("App not initialized"))
        }
    }

    pub fn connection_config(&self) -> Result<String, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            if !instance.connections_supported() {
                return Err(AppError {
                    code: ErrorCode::Unsupported,
                    message: "connections interface not supported by this component version"
                        .to_string(),
                }
                .into());
            }

            instance.call_connection_config(store).map_err(|err| {
                runtime_error(format!("Failed to read connection-config: {err}"))
            })
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    pub fn initialize(&self, component_path: String, env_vars: HashMap<String, String>) -> Result<(), Error> {
        let mut this = self.0.borrow_mut();
        let engine = build_engine();
        let linker = build_linker(&engine).map_err(|e| {
            runtime_error(format!("Failed to build linker: {}", e))
        })?;
        let mut store = if env_vars.is_empty() {
            build_store(&engine, None)
        } else {
            build_store(&engine, Some(env_vars))
        };

        let app = app(component_path.clone(), engine, &mut store, linker).map_err(|e| {
            if e.to_string().contains("Incompatible WASM file version") {
                runtime_error(e.to_string())
            } else {
                runtime_error(format!("Failed to initialize app: {}", e))
            }
        })?;

        this.component_path = component_path;
        *this.instance.borrow_mut() = Some(app);
        *this.store.borrow_mut() = Some(store);

        Ok(())
    }

    pub fn trigger_ids(&self) -> Result<Vec<String>, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            match instance.call_trigger_ids(store) {
                Ok(result) => result.map_err(Into::into),
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone().into())
                    } else {
                        Err(runtime_error(format!("Unexpected error: {:?}", err)))
                    }
                }
            }
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    fn read_v6_schema(
        &self,
        connection_serialized_data: Option<&str>,
        read: impl FnOnce(
            &v6::Bridge,
            &mut Store<AppState>,
        ) -> wasmtime::Result<
            Result<SchemaResponse, v6::standout::app::types::AppError>,
        >,
    ) -> Result<(String, Option<String>), Error> {
        let binding = self.0.borrow();
        let instance = binding.instance.borrow();
        let mut store = binding.store.borrow_mut();
        let (Some(BridgeWrapper::V6(app)), Some(store)) = (instance.as_ref(), store.as_mut())
        else {
            return Err(runtime_error("Expected a WIT v6 component"));
        };
        if let Some(serialized_data) = connection_serialized_data {
            apply_connection_tls(store, serialized_data).map_err(Error::from)?;
        }
        let result = read(app, store)
            .map_err(|err| runtime_error(err.to_string()))
            .and_then(|response| {
                let response = response.map_err(AppError::from)?;
                Ok(match response {
                    SchemaResponse::Complete(json) => ("complete".into(), Some(json)),
                    SchemaResponse::Partial(json) => ("partial".into(), Some(json)),
                    SchemaResponse::ConnectionRequired => ("connection_required".into(), None),
                })
            });
        clear_connection_tls(store);
        result
    }

    pub fn action_schema_result(
        &self,
        output: bool,
        action_id: String,
        connection: Option<RConnection>,
        serialized_input: String,
        reference: Option<Value>,
    ) -> Result<(String, Option<String>), Error> {
        let reference = reference
            .map(RActionContext::parse_reference_object)
            .transpose()?;
        let tls_data = connection
            .as_ref()
            .map(|c| c.inner.serialized_data.clone());
        let ctx = ActionSchemaContext {
            action_id,
            connection: connection.map(|c| (&c.inner).into()),
            serialized_input,
            reference_object: reference.as_ref().map(Into::into),
        };
        self.read_v6_schema(tls_data.as_deref(), |app, store| {
            let actions = app.standout_app_actions();
            if output {
                actions.call_output_schema(store, &ctx)
            } else {
                actions.call_input_schema(store, &ctx)
            }
        })
    }

    pub fn trigger_schema_result(
        &self,
        output: bool,
        trigger_id: String,
        connection: Option<RConnection>,
        serialized_input: String,
        store: String,
    ) -> Result<(String, Option<String>), Error> {
        let tls_data = connection
            .as_ref()
            .map(|c| c.inner.serialized_data.clone());
        let ctx = TriggerSchemaContext {
            trigger_id,
            connection: connection.map(|c| (&c.inner).into()),
            serialized_input,
            store,
        };
        self.read_v6_schema(tls_data.as_deref(), |app, store| {
            let triggers = app.standout_app_triggers();
            if output {
                triggers.call_output_schema(store, &ctx)
            } else {
                triggers.call_input_schema(store, &ctx)
            }
        })
    }

    pub fn trigger_input_schema(&self, context: RTriggerContext) -> Result<String, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            let context_ctx: TriggerContext = context.into();
            apply_connection_tls(store, &context_ctx.connection.serialized_data)
                .map_err(Error::from)?;
            let result = match instance.call_trigger_input_schema(store, &context_ctx) {
                Ok(result) => result.map_err(Into::into),
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone().into())
                    } else {
                        Err(runtime_error(format!("Unexpected error: {:?}", err)))
                    }
                }
            };
            clear_connection_tls(store);
            result
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    pub fn trigger_output_schema(&self, context: RTriggerContext) -> Result<String, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            let context_ctx: TriggerContext = context.into();
            apply_connection_tls(store, &context_ctx.connection.serialized_data)
                .map_err(Error::from)?;
            let result = match instance.call_trigger_output_schema(store, &context_ctx) {
                Ok(result) => result.map_err(Into::into),
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone().into())
                    } else {
                        Err(runtime_error(format!("Unexpected error: {:?}", err)))
                    }
                }
            };
            clear_connection_tls(store);
            result
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    pub fn rb_fetch_events(&self, context: Value) -> Result<RTriggerResponse, magnus::Error> {
        let context: RTriggerContext = TryConvert::try_convert(context).unwrap();
        let response = self.fetch_events(context.into());

        match response {
            Ok(response) => Ok(response.into()),
            Err(err) => Err(err.into()),
        }
    }

    fn fetch_events(&self, context: TriggerContext) -> Result<TriggerResponse, AppError> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            apply_connection_tls(store, &context.connection.serialized_data)?;
            let result = match instance.call_fetch_events(store, &context) {
                Ok(response) => response,
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone())
                    } else {
                        Err(AppError {
                            code: ErrorCode::InternalError,
                            message: format!("Unexpected error: {:?}", err),
                        })
                    }
                }
            };
            clear_connection_tls(store);
            result
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            })
        }
    }

    pub fn action_ids(&self) -> Result<Vec<String>, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            match instance.call_action_ids(store) {
                Ok(result) => result.map_err(Into::into),
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone().into())
                    } else {
                        Err(runtime_error(format!("Unexpected error: {:?}", err)))
                    }
                }
            }
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    pub fn action_input_schema(&self, context: RActionContext) -> Result<String, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            let context_ctx: ActionContext = context.into();
            apply_connection_tls(store, &context_ctx.connection.serialized_data)
                .map_err(Error::from)?;
            let result = match instance.call_action_input_schema(store, &context_ctx) {
                Ok(result) => result.map_err(Into::into),
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone().into())
                    } else {
                        Err(runtime_error(format!("Unexpected error: {:?}", err)))
                    }
                }
            };
            clear_connection_tls(store);
            result
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    pub fn action_output_schema(&self, context: RActionContext) -> Result<String, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            let context_ctx: ActionContext = context.into();
            apply_connection_tls(store, &context_ctx.connection.serialized_data)
                .map_err(Error::from)?;
            let result = match instance.call_action_output_schema(store, &context_ctx) {
                Ok(result) => result.map_err(Into::into),
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone().into())
                    } else {
                        Err(runtime_error(format!("Unexpected error: {:?}", err)))
                    }
                }
            };
            clear_connection_tls(store);
            result
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            }
            .into())
        }
    }

    pub fn rb_execute_action(&self, context: Value) -> Result<RActionResponse, magnus::Error> {
        let context: RActionContext = TryConvert::try_convert(context).unwrap();
        let response = self.execute_action(context.into());

        match response {
            Ok(response) => Ok(response.into()),
            Err(err) => Err(err.into()),
        }
    }

    fn execute_action(&self, context: ActionContext) -> Result<ActionResponse, AppError> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            apply_connection_tls(store, &context.connection.serialized_data)?;
            let result = match instance.call_execute(store, &context) {
                Ok(response) => response,
                Err(err) => {
                    if let Some(wit_err) = err.downcast_ref::<AppError>() {
                        Err(wit_err.clone())
                    } else {
                        Err(AppError {
                            code: ErrorCode::InternalError,
                            message: format!("Unexpected error: {:?}", err),
                        })
                    }
                }
            };
            clear_connection_tls(store);
            result
        } else {
            Err(AppError {
                code: ErrorCode::InternalError,
                message: "App instance couldn't be initialized".to_string(),
            })
        }
    }
}

fn apply_connection_tls(
    store: &mut Store<AppState>,
    serialized_data: &str,
) -> Result<(), AppError> {
    store
        .data_mut()
        .apply_connection_tls(serialized_data)
        .map_err(|message| AppError {
            code: ErrorCode::Misconfigured,
            message,
        })
}

fn clear_connection_tls(store: &mut Store<AppState>) {
    store.data_mut().clear_connection_tls();
}

#[cfg(test)]
mod retained_body_tests {
    use super::{MutRApp, RApp};
    use crate::component::{app, build_engine, build_linker, build_store};
    use crate::types::{ActionContext, Connection, TriggerContext};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::process::Command;

    const BODY: usize = 256 * 1024;

    fn build_connector() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/body_retention_connector");
        let status = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .current_dir(&dir)
            .env_remove("CARGO_TARGET_DIR")
            .status()
            .expect("spawn connector build");
        assert!(status.success(), "connector build failed");
        dir.join("target/wasm32-wasip2/release/body_retention_connector.wasm")
    }

    fn connection() -> Connection {
        Connection {
            id: "connection".into(),
            name: "connection".into(),
            serialized_data: "{}".into(),
        }
    }

    fn action_context() -> ActionContext {
        ActionContext {
            action_id: "retain-bodies".into(),
            connection: connection(),
            serialized_input: "{}".into(),
            reference_object: None,
        }
    }

    fn trigger_context() -> TriggerContext {
        TriggerContext {
            trigger_id: "retain-bodies".into(),
            connection: connection(),
            store: String::new(),
            serialized_input: "{}".into(),
        }
    }

    fn load_app() -> MutRApp {
        let wasm = build_connector();
        let engine = build_engine();
        let linker = build_linker(&engine).expect("linker");
        let mut store = build_store(&engine, None);
        let instance = app(
            wasm.to_string_lossy().into_owned(),
            engine,
            &mut store,
            linker,
        )
        .expect("instantiate connector");
        MutRApp(RefCell::new(RApp {
            component_path: wasm.to_string_lossy().into_owned(),
            instance: RefCell::new(Some(instance)),
            store: RefCell::new(Some(store)),
        }))
    }

    fn assert_bounded(label: &str) {
        let peak = crate::body_retention_alloc::peak_growth();
        let held = crate::body_retention_alloc::current_growth();
        // One binary body and one string body, each stored once, with slack
        // for the lift into the host. Eight retained handles would be far above this.
        let limit = BODY * 6;
        assert!(
            peak < limit,
            "{label}: host allocated {peak} extra bytes for one {BODY}-byte binary body and one {BODY}-byte string body retained on many builder handles (limit {limit})"
        );
        assert!(
            held < limit,
            "{label}: after the call returned, the reused host store still held {held} extra bytes (limit {limit})"
        );
    }

    #[test]
    fn retained_request_bodies_do_not_accumulate_in_the_reused_store() {
        let loaded = load_app();

        crate::body_retention_alloc::reset_growth();
        loaded
            .execute_action(action_context())
            .expect("connector execute should finish");
        assert_bounded("execute");

        crate::body_retention_alloc::reset_growth();
        loaded
            .fetch_events(trigger_context())
            .expect("connector fetch should finish");
        assert_bounded("fetch");

        let binding = loaded.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();
        let (Some(instance), Some(store)) = (&mut *instance, &mut *store) else {
            panic!("connector was not kept on the host store");
        };

        crate::body_retention_alloc::reset_growth();
        instance
            .call_action_input_schema(store, &action_context())
            .expect("schema call")
            .expect("schema result");
        assert_bounded("action input schema");

        crate::body_retention_alloc::reset_growth();
        instance
            .call_action_output_schema(store, &action_context())
            .expect("schema call")
            .expect("schema result");
        assert_bounded("action output schema");

        crate::body_retention_alloc::reset_growth();
        instance
            .call_trigger_input_schema(store, &trigger_context())
            .expect("schema call")
            .expect("schema result");
        assert_bounded("trigger input schema");

        crate::body_retention_alloc::reset_growth();
        instance
            .call_trigger_output_schema(store, &trigger_context())
            .expect("schema call")
            .expect("schema result");
        assert_bounded("trigger output schema");
    }
}
