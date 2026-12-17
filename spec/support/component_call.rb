# frozen_string_literal: true

# Child process for execution-limit specs. Prints one status line and exits:
#   0  the call raised (execution was interrupted or otherwise rejected)
#   10 the call returned a normal result
#   12 the component failed to load before the call under test

require "app_bridge"
require "json"

wasm = ARGV.fetch(0)
attack = ENV["APP_BRIDGE_ATTACK"].to_s
operation = ENV.fetch("APP_BRIDGE_OPERATION", nil)
env = attack.empty? ? {} : { "APP_BRIDGE_ATTACK" => attack }

def connection
  AppBridge::Connection.new("1", "example", "{}")
end

def action_context
  AppBridge::ActionContext.new("example", connection, "{}")
end

def trigger_context
  AppBridge::TriggerContext.new("example", connection, "", "{}")
end

begin
  app = AppBridge::App.new(wasm, environment_variables: env)
rescue StandardError => e
  if operation == "init"
    warn "RAISED #{e.class}: #{e.message}"
    exit 0
  end
  warn "LOAD_FAILED #{e.class}: #{e.message}"
  exit 12
end

begin
  case operation
  when "init"
    warn "COMPLETED init"
    exit 10
  when "execute"
    app.execute_action(action_context)
  when "fetch"
    app.fetch_events(trigger_context)
  when "action-ids"
    app.action_ids
  when "trigger-ids"
    app.trigger_ids
  when "action-input-schema"
    app.action_input_schema(action_context)
  when "action-output-schema"
    app.action_output_schema(action_context)
  when "trigger-input-schema"
    app.trigger_input_schema(trigger_context)
  when "trigger-output-schema"
    app.trigger_output_schema(trigger_context)
  when "schema-result-action-input"
    app.schema_result(:action, :input, key: "example")
  when "schema-result-action-output"
    app.schema_result(:action, :output, key: "example")
  when "schema-result-trigger-input"
    app.schema_result(:trigger, :input, key: "example")
  when "schema-result-trigger-output"
    app.schema_result(:trigger, :output, key: "example")
  when "connection-config"
    app.connection_config
  else
    warn "UNKNOWN #{operation}"
    exit 12
  end
  warn "COMPLETED #{operation}"
  exit 10
rescue StandardError => e
  warn "RAISED #{e.class}: #{e.message}"
  exit 0
end
