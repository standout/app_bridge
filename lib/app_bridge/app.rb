# frozen_string_literal: true

require "json"
require "timeout"

module AppBridge
  # An app that can be used to fetch events and execute actions.
  class App
    MAX_PAYLOAD_BYTES = 64 * 1024

    def initialize(component_path, environment_variables: {})
      @component_path = component_path
      @environment_variables = environment_variables
      _rust_initialize(component_path, environment_variables)
    rescue StandardError
      raise InternalError, "Incompatible WASM file version"
    end

    # Returns [status, serialized JSON Schema or nil].
    def schema_result(kind, direction, key:, connection: nil, **context)
      raise ArgumentError, "Unknown schema direction" unless %i[input output].include?(direction)

      case kind
      when :action then action_schema_result(direction, key, connection, **context)
      when :trigger then trigger_schema_result(direction, key, connection, **context)
      else raise ArgumentError, "Unknown definition kind"
      end
    end

    def fetch_events(context)
      response = request_events_with_timeout(context)

      events = response.events
      validate_number_of_events!(events)
      events.each { |event| validate_payload_size!(event.serialized_data, EventTooLargeError, "Event") }
      validate_payload_size!(response.store, StoreTooLargeError, "Store")

      response
    end

    def execute_action(context)
      response = request_action_with_timeout(context)

      # The output must be read once and measured before it is parsed or any
      # file in it is uploaded, otherwise file replacement hides its real size.
      serialized_output = response.serialized_output
      validate_payload_size!(serialized_output, ActionResponseTooLargeError, "Action response")

      # Process files: find file-output fields in schema and replace with blob IDs
      processed_output = process_files(serialized_output, context)

      validate_payload_size!(processed_output, ActionResponseTooLargeError, "Action response")

      # Return new response with processed output
      response.with_output(processed_output)
    end

    def timeout_seconds
      30 # seconds
    end

    def connections_supported?
      _rust_connections_supported?
    end

    def connection_config
      json = _rust_connection_config
      ConnectionConfigValidator.validate!(json)
      json
    end

    private

    def action_schema_result(direction, key, connection, input: "{}", reference_object: nil)
      if wit_major_version >= 6
        return _action_schema_result(direction == :output, key, connection, input,
                                     reference_object)
      end
      legacy_schema(connection) do |credential|
        context = ActionContext.new(key, credential, input, reference_object)
        public_send("action_#{direction}_schema", context)
      end
    end

    def trigger_schema_result(direction, key, connection, input: "{}", store: "")
      return _trigger_schema_result(direction == :output, key, connection, input, store) if wit_major_version >= 6

      legacy_schema(connection) do |credential|
        context = TriggerContext.new(key, credential, store, input)
        public_send("trigger_#{direction}_schema", context)
      end
    end

    def wit_major_version
      wit_version.to_s.split(".", 2).first.to_i
    end

    def legacy_schema(connection)
      ["complete", yield(connection || Connection.new("", "", "{}"))]
    rescue AppBridge::Error, RuntimeError
      raise if connection

      ["connection_required", nil]
    end

    def validate_number_of_events!(events)
      return if events.size <= 100

      raise TooManyEventsError, "Maximum 100 events allowed"
    end

    def validate_payload_size!(payload, error_class, label)
      return if payload.bytesize <= MAX_PAYLOAD_BYTES

      raise error_class, "#{label} size exceeds 64 kB limit"
    end

    def request_action_with_timeout(context)
      Timeout.timeout(timeout_seconds, TimeoutError, "Action exceeded #{timeout_seconds} seconds") do
        _rust_execute_action(context)
      end
    end

    def request_events_with_timeout(context)
      Timeout.timeout(timeout_seconds, TimeoutError, "Polling exceeded #{timeout_seconds} seconds") do
        _rust_fetch_events(context)
      end
    end

    # Process files in the response based on output schema
    def process_files(serialized_output, context)
      data = JSON.parse(serialized_output)
      schema = parse_output_schema(context)
      JSON.generate(FileProcessor.call(data, schema))
    rescue JSON::ParserError
      # Schema parsing failed, return original output
      serialized_output
    end

    def parse_output_schema(context)
      JSON.parse(action_output_schema(context))
    end
  end
end
