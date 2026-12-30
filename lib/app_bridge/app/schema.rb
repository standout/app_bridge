# frozen_string_literal: true

module AppBridge
  class App
    # Schema lookup for actions/triggers (WIT SchemaResponse vs legacy string schemas).
    module Schema
      private

      def action_schema_result(direction, key, connection, input: "{}", reference_object: nil)
        if schema_response_wit?
          return _action_schema_result(direction == :output, key, connection, input,
                                       reference_object)
        end
        legacy_schema(connection) do |credential|
          context = ActionContext.new(key, credential, input, reference_object)
          public_send("action_#{direction}_schema", context)
        end
      end

      def trigger_schema_result(direction, key, connection, input: "{}", store: "")
        return _trigger_schema_result(direction == :output, key, connection, input, store) if schema_response_wit?

        legacy_schema(connection) do |credential|
          context = TriggerContext.new(key, credential, store, input)
          public_send("trigger_#{direction}_schema", context)
        end
      end

      # WIT 6+ returns SchemaResponse (complete/partial/connection-required).
      def schema_response_wit?
        %w[6.0.0 7.0.0].include?(wit_version)
      end

      def legacy_schema(connection)
        ["complete", yield(connection || Connection.new("", "", "{}"))]
      rescue AppBridge::Error, RuntimeError
        raise if connection

        ["connection_required", nil]
      end
    end
  end
end
