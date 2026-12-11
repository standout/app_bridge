wit_bindgen::generate!({
    path: "../../../../ext/app_bridge/wit/v6",
    world: "bridge",
});

use std::hint::black_box;
use std::time::Duration;

use exports::standout::app::actions::Guest as ActionsGuest;
use exports::standout::app::connections::Guest as ConnectionsGuest;
use exports::standout::app::triggers::Guest as TriggersGuest;
use standout::app::types::{
    ActionContext, ActionResponse, ActionSchemaContext, AppError, SchemaResponse, TriggerContext,
    TriggerResponse, TriggerSchemaContext,
};

struct Guest;

fn attack() -> String {
    std::env::var("APP_BRIDGE_ATTACK").unwrap_or_default()
}

fn spin() -> ! {
    loop {
        black_box(1);
    }
}

fn hang_if(kind: &str) {
    if attack() == kind {
        spin();
    }
}

/// Touch `bytes` of guest linear memory so the engine must commit pages.
fn commit(bytes: usize) {
    let mut buf = vec![0u8; bytes];
    let mut index = 0;
    while index < buf.len() {
        buf[index] = 1;
        index += 4096;
    }
    black_box(&buf);
}

fn busy_execute() -> Result<ActionResponse, AppError> {
    match attack().as_str() {
        "execute" => spin(),
        "memory" => commit(80 * 1024 * 1024),
        "memory-ok" => commit(1024 * 1024),
        // Blocks inside a WASI host import. Epoch checks do not run there.
        "host-sleep" => std::thread::sleep(Duration::from_secs(300)),
        _ => {}
    }
    Ok(ActionResponse {
        serialized_output: r#"{"ok":true}"#.to_string(),
    })
}

fn schema_ok() -> Result<SchemaResponse, AppError> {
    Ok(SchemaResponse::Complete(
        r#"{"type":"object","additionalProperties":true}"#.to_string(),
    ))
}

impl ActionsGuest for Guest {
    fn action_ids() -> Result<Vec<String>, AppError> {
        hang_if("action-ids");
        Ok(vec!["example".into()])
    }

    fn input_schema(_ctx: ActionSchemaContext) -> Result<SchemaResponse, AppError> {
        hang_if("action-input-schema");
        schema_ok()
    }

    fn output_schema(_ctx: ActionSchemaContext) -> Result<SchemaResponse, AppError> {
        hang_if("action-output-schema");
        schema_ok()
    }

    fn execute(_ctx: ActionContext) -> Result<ActionResponse, AppError> {
        busy_execute()
    }
}

impl TriggersGuest for Guest {
    fn trigger_ids() -> Result<Vec<String>, AppError> {
        hang_if("trigger-ids");
        Ok(vec!["example".into()])
    }

    fn input_schema(_ctx: TriggerSchemaContext) -> Result<SchemaResponse, AppError> {
        hang_if("trigger-input-schema");
        schema_ok()
    }

    fn output_schema(_ctx: TriggerSchemaContext) -> Result<SchemaResponse, AppError> {
        hang_if("trigger-output-schema");
        schema_ok()
    }

    fn fetch_events(ctx: TriggerContext) -> Result<TriggerResponse, AppError> {
        hang_if("fetch");
        Ok(TriggerResponse {
            store: ctx.store,
            events: vec![],
        })
    }
}

impl ConnectionsGuest for Guest {
    fn connection_config() -> String {
        hang_if("connection-config");
        r#"{"strategies":[],"default_strategy":"","runtime":{}}"#.to_string()
    }
}

export!(Guest);
