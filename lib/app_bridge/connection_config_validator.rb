# frozen_string_literal: true

module AppBridge
  # Validates connection-config JSON against the bundled JSON Schema.
  class ConnectionConfigValidator < JsonSchemaValidator
    SCHEMA_PATH = File.expand_path(
      "../../ext/app_bridge/docs/connection-config-schema.json",
      __dir__
    )

    private

    def document_name = "connection-config"

    def error_class = ConnectionConfigError
  end
end
