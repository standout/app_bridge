wit_bindgen::generate!({
    path: "../../wit/v4_1",
    world: "bridge",
});

use standout::app::http::{Method, RequestBuilder};
use standout::app::types::{
    ActionContext, ActionResponse, AppError, TriggerContext, TriggerResponse,
};
use std::sync::Mutex;

/// Handles the connector keeps alive across host calls.
/// Dropping a handle is what frees the host's copy of the body.
static KEPT: Mutex<Vec<RequestBuilder>> = Mutex::new(Vec::new());

const BODY_LEN: usize = 256 * 1024;
const EXTRA_HEADERS: usize = 8;

fn retain_builder_handles() {
    let bytes = vec![0x5Au8; BODY_LEN];
    let mut current = RequestBuilder::new().body_bytes(&bytes);
    drop(bytes);

    let mut kept = KEPT.lock().expect("builder list");
    for index in 0..EXTRA_HEADERS {
        let next = current.header("X-Keep", &index.to_string());
        kept.push(current);
        current = next;
    }
    let next = current.method(Method::Post);
    kept.push(current);
    current = next;
    let next = current.url("http://127.0.0.1/not-sent");
    kept.push(current);
    current = next;
    let next = current.headers(&[("X-Many".to_string(), "1".to_string())]);
    kept.push(current);
    current = next;

    let text = "y".repeat(BODY_LEN);
    let next = current.body(&text);
    kept.push(current);
    current = next;
    drop(text);
    for index in 0..EXTRA_HEADERS {
        let next = current.header("X-Str", &index.to_string());
        kept.push(current);
        current = next;
    }
    let next = current.method(Method::Put);
    kept.push(current);
    current = next;
    let next = current.url("http://127.0.0.1/not-sent-2");
    kept.push(current);
    current = next;
    let next = current.headers(&[("X-Str-Many".to_string(), "1".to_string())]);
    kept.push(current);
    kept.push(next);
}

struct Connector;

impl exports::standout::app::actions::Guest for Connector {
    fn action_ids() -> Result<Vec<String>, AppError> {
        Ok(vec!["retain-bodies".into()])
    }

    fn input_schema(_ctx: ActionContext) -> Result<String, AppError> {
        retain_builder_handles();
        Ok("{}".into())
    }

    fn output_schema(_ctx: ActionContext) -> Result<String, AppError> {
        retain_builder_handles();
        Ok("{}".into())
    }

    fn execute(_ctx: ActionContext) -> Result<ActionResponse, AppError> {
        retain_builder_handles();
        Ok(ActionResponse {
            serialized_output: "{}".into(),
        })
    }
}

impl exports::standout::app::triggers::Guest for Connector {
    fn trigger_ids() -> Result<Vec<String>, AppError> {
        Ok(vec!["retain-bodies".into()])
    }

    fn input_schema(_ctx: TriggerContext) -> Result<String, AppError> {
        retain_builder_handles();
        Ok("{}".into())
    }

    fn output_schema(_ctx: TriggerContext) -> Result<String, AppError> {
        retain_builder_handles();
        Ok("{}".into())
    }

    fn fetch_events(ctx: TriggerContext) -> Result<TriggerResponse, AppError> {
        retain_builder_handles();
        Ok(TriggerResponse {
            store: ctx.store,
            events: vec![],
        })
    }
}

export!(Connector);
