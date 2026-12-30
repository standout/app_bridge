# frozen_string_literal: true

module AppBridge
  # Validates trigger-now-config JSON against the bundled profile schema and the
  # Draft 2020-12 metaschema (so nested property schemas must be valid JSON Schema).
  class TriggerNowConfigValidator < JsonSchemaValidator
    SCHEMA_PATH = File.expand_path(
      "../../ext/app_bridge/docs/trigger-now-config-schema.json",
      __dir__
    )

    def validate(data)
      parsed = parse_data(data)
      self.class.schemer.validate(parsed).to_a +
        JSONSchemer.draft202012.validate(parsed).to_a
    end

    private

    def document_name = "trigger-now-config"

    def error_class = TriggerNowConfigError
  end
end
