# frozen_string_literal: true

module AppBridge
  # Validates trigger-now-config JSON against the bundled JSON Schema.
  class TriggerNowConfigValidator < JsonSchemaValidator
    SCHEMA_PATH = File.expand_path(
      "../../ext/app_bridge/docs/trigger-now-config-schema.json",
      __dir__
    )

    private

    def document_name = "trigger-now-config"

    def error_class = TriggerNowConfigError
  end
end
