use crate::component::v6;
use crate::component::v7;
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

/// Canonical schema-response status shared by WIT v6/v7 (identical variants).
enum SchemaStatus {
    Complete(String),
    Partial(String),
    ConnectionRequired,
}

impl SchemaStatus {
    fn into_tuple(self) -> (String, Option<String>) {
        match self {
            Self::Complete(json) => ("complete".into(), Some(json)),
            Self::Partial(json) => ("partial".into(), Some(json)),
            Self::ConnectionRequired => ("connection_required".into(), None),
        }
    }
}

macro_rules! impl_from_schema_response {
    ($v:ident) => {
        impl From<$v::standout::app::types::SchemaResponse> for SchemaStatus {
            fn from(response: $v::standout::app::types::SchemaResponse) -> Self {
                use $v::standout::app::types::SchemaResponse as R;
                match response {
                    R::Complete(json) => Self::Complete(json),
                    R::Partial(json) => Self::Partial(json),
                    R::ConnectionRequired => Self::ConnectionRequired,
                }
            }
        }
    };
}

impl_from_schema_response!(v6);
impl_from_schema_response!(v7);

macro_rules! call_wit_schema {
    ($app:expr, $iface:ident, $store:expr, $ctx:expr, $output:expr) => {{
        let iface = $app.$iface();
        let response = if $output {
            iface.call_output_schema($store, &$ctx)
        } else {
            iface.call_input_schema($store, &$ctx)
        }
        .map_err(|err| runtime_error(err.to_string()))?
        .map_err(AppError::from)?;
        Ok(SchemaStatus::from(response).into_tuple())
    }};
}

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

    pub fn trigger_now_config_supported(&self) -> Result<bool, Error> {
        let binding = self.0.borrow();
        let instance = binding.instance.borrow();

        if let Some(instance) = &*instance {
            Ok(instance.trigger_now_config_supported())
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

    pub fn trigger_now_config(&self, trigger_id: String) -> Result<String, Error> {
        let binding = self.0.borrow();
        let mut instance = binding.instance.borrow_mut();
        let mut store = binding.store.borrow_mut();

        if let (Some(instance), Some(store)) = (&mut *instance, &mut *store) {
            if !instance.trigger_now_config_supported() {
                return Ok("{}".to_string());
            }

            instance
                .call_trigger_now_config(store, &trigger_id)
                .map_err(|err| {
                    runtime_error(format!("Failed to read trigger-now-config: {err}"))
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
        let binding = self.0.borrow();
        let instance = binding.instance.borrow();
        let mut store = binding.store.borrow_mut();
        let (Some(instance), Some(store)) = (instance.as_ref(), store.as_mut()) else {
            return Err(runtime_error("App instance couldn't be initialized"));
        };

        if let Some(serialized_data) = tls_data.as_deref() {
            apply_connection_tls(store, serialized_data).map_err(Error::from)?;
        }
        let result = (|| match instance {
            BridgeWrapper::V6(app) => {
                let ctx = v6::standout::app::types::ActionSchemaContext {
                    action_id,
                    connection: connection.map(|c| (&c.inner).into()),
                    serialized_input,
                    reference_object: reference.as_ref().map(Into::into),
                };
                call_wit_schema!(app, standout_app_actions, &mut *store, ctx, output)
            }
            BridgeWrapper::V7(app) => {
                let ctx = v7::standout::app::types::ActionSchemaContext {
                    action_id,
                    connection: connection.map(|c| (&c.inner).into()),
                    serialized_input,
                    reference_object: reference.as_ref().map(Into::into),
                };
                call_wit_schema!(app, standout_app_actions, &mut *store, ctx, output)
            }
            _ => Err(runtime_error(
                "schema_result requires a WIT v6 or v7 component",
            )),
        })();
        clear_connection_tls(store);
        result
    }

    pub fn trigger_schema_result(
        &self,
        output: bool,
        trigger_id: String,
        connection: Option<RConnection>,
        serialized_input: String,
        store_value: String,
    ) -> Result<(String, Option<String>), Error> {
        let tls_data = connection
            .as_ref()
            .map(|c| c.inner.serialized_data.clone());
        let binding = self.0.borrow();
        let instance = binding.instance.borrow();
        let mut store = binding.store.borrow_mut();
        let (Some(instance), Some(store)) = (instance.as_ref(), store.as_mut()) else {
            return Err(runtime_error("App instance couldn't be initialized"));
        };

        if let Some(serialized_data) = tls_data.as_deref() {
            apply_connection_tls(store, serialized_data).map_err(Error::from)?;
        }
        let result = (|| match instance {
            BridgeWrapper::V6(app) => {
                let ctx = v6::standout::app::types::TriggerSchemaContext {
                    trigger_id,
                    connection: connection.map(|c| (&c.inner).into()),
                    serialized_input,
                    store: store_value,
                };
                call_wit_schema!(app, standout_app_triggers, &mut *store, ctx, output)
            }
            BridgeWrapper::V7(app) => {
                let ctx = v7::standout::app::types::TriggerSchemaContext {
                    trigger_id,
                    connection: connection.map(|c| (&c.inner).into()),
                    serialized_input,
                    store: store_value,
                    trigger_now_input: None,
                };
                call_wit_schema!(app, standout_app_triggers, &mut *store, ctx, output)
            }
            _ => Err(runtime_error(
                "schema_result requires a WIT v6 or v7 component",
            )),
        })();
        clear_connection_tls(store);
        result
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
