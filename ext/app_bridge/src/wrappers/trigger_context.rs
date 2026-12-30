use magnus::{prelude::*, scan_args::scan_args, Error, TryConvert, Value};
use crate::error_mapping::runtime_error;
use crate::types::TriggerContext;
use super::connection::RConnection;

#[magnus::wrap(class = "AppBridge::TriggerContext")]
pub struct RTriggerContext {
    inner: TriggerContext,
    wrapped_connection: Option<RConnection>,
}

impl RTriggerContext {
    pub fn new(args: &[Value]) -> Result<Self, Error> {
        let args = scan_args::<(String, Value, String, String), (Option<Value>,), (), (), (), ()>(args)?;
        let (trigger_id, connection, store, serialized_input) = args.required;
        let (trigger_now_input,) = args.optional;
        Self::build(trigger_id, connection, store, serialized_input, trigger_now_input)
    }

    fn build(
        trigger_id: String,
        connection: Value,
        store: String,
        serialized_input: String,
        trigger_now_input: Option<Value>,
    ) -> Result<Self, Error> {
        if connection.is_nil() {
            return Err(runtime_error("Connection is required"));
        }

        let wrapped_connection: RConnection = match TryConvert::try_convert(connection) {
            Ok(conn) => conn,
            Err(_) => return Err(runtime_error("Connection is required")),
        };

        let trigger_now_input = match trigger_now_input {
            Some(value) if !value.is_nil() => {
                let s: String = TryConvert::try_convert(value)?;
                if s.is_empty() { None } else { Some(s) }
            }
            _ => None,
        };

        let inner = TriggerContext {
            trigger_id,
            connection: wrapped_connection.clone().into(),
            store,
            serialized_input,
            trigger_now_input,
        };
        Ok(Self {
            inner,
            wrapped_connection: Some(wrapped_connection),
        })
    }

    pub fn trigger_id(&self) -> String {
        self.inner.trigger_id.clone()
    }

    pub fn connection(&self) -> RConnection {
        self.wrapped_connection.clone().unwrap()
    }

    pub fn store(&self) -> String {
        self.inner.store.clone()
    }

    pub fn serialized_input(&self) -> String {
        self.inner.serialized_input.clone()
    }

    pub fn trigger_now_input(&self) -> Option<String> {
        self.inner.trigger_now_input.clone()
    }
}

impl TryConvert for RTriggerContext {
    fn try_convert(val: Value) -> Result<Self, Error> {
        let connection_val: Value = val.funcall("connection", ())?;
        let store: String = val.funcall("store", ())?;
        let trigger_id: String = val.funcall("trigger_id", ())?;
        let serialized_input: String = val.funcall("serialized_input", ())?;
        let trigger_now_input = match val.check_funcall::<_, _, Value>("trigger_now_input", ()) {
            None => None,
            Some(Ok(value)) if value.is_nil() => None,
            Some(Ok(value)) => Some(value),
            Some(Err(err)) => return Err(err),
        };

        Self::build(trigger_id, connection_val, store, serialized_input, trigger_now_input)
    }
}

impl From<RTriggerContext> for TriggerContext {
    fn from(rtrigger_context: RTriggerContext) -> Self {
        rtrigger_context.inner
    }
}
