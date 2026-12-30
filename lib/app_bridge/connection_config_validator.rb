# frozen_string_literal: true

module AppBridge
  # Validates connection-config JSON against the bundled profile schema, and nested
  # connection_schema values against the Draft 2020-12 metaschema.
  class ConnectionConfigValidator < JsonSchemaValidator
    SCHEMA_PATH = File.expand_path(
      "../../ext/app_bridge/docs/connection-config-schema.json",
      __dir__
    )

    def validate(data)
      parsed = parse_data(data)
      self.class.schemer.validate(parsed).to_a + connection_schema_errors(parsed)
    end

    private

    def document_name = "connection-config"

    def error_class = ConnectionConfigError

    def connection_schema_errors(parsed)
      return [] unless parsed.is_a?(Hash)

      draft202012_errors(parsed["connection_schema"], "/connection_schema") +
        strategy_connection_schema_errors(parsed["strategies"])
    end

    def strategy_connection_schema_errors(strategies)
      Array(strategies).flat_map.with_index do |strategy, index|
        next [] unless strategy.is_a?(Hash)

        draft202012_errors(
          strategy["connection_schema"],
          "/strategies/#{index}/connection_schema"
        )
      end
    end

    def draft202012_errors(schema, pointer_prefix)
      return [] unless schema.is_a?(Hash)

      JSONSchemer.draft202012.validate(schema).map do |error|
        pointer = error["data_pointer"].to_s
        pointer = "" if pointer.empty? || pointer == "/"
        error.merge("data_pointer" => "#{pointer_prefix}#{pointer}")
      end
    end
  end
end
