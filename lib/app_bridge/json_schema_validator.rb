# frozen_string_literal: true

require "json"
require "json_schemer"

module AppBridge
  # Shared JSON Schema validation against a bundled schema file.
  # Subclasses set SCHEMA_PATH and implement #document_name / #error_class.
  class JsonSchemaValidator
    class << self
      def validate!(data)
        new.validate!(data)
      end

      def validate(data)
        new.validate(data)
      end

      def schema
        @schema ||= JSON.parse(File.read(self::SCHEMA_PATH))
      end

      def schemer
        @schemer ||= JSONSchemer.schema(schema)
      end
    end

    def validate!(data)
      errors = validate(data)
      return if errors.empty?

      raise error_class, format_errors(errors)
    end

    def validate(data)
      parsed = parse_data(data)
      self.class.schemer.validate(parsed).to_a
    end

    private

    def document_name
      raise NotImplementedError, "#{self.class} must implement #document_name"
    end

    def error_class
      raise NotImplementedError, "#{self.class} must implement #error_class"
    end

    def parse_data(data)
      case data
      when Hash then deep_stringify_keys(data)
      when String then parse_json_object(data)
      else raise_must_be_object
      end
    end

    def parse_json_object(json)
      parsed = deep_stringify_keys(JSON.parse(json))
      raise_must_be_object unless parsed.is_a?(Hash)

      parsed
    rescue JSON::ParserError => e
      raise error_class, "Invalid #{document_name} JSON: #{e.message}"
    end

    def raise_must_be_object
      raise error_class, "#{document_name} must be a JSON object"
    end

    def deep_stringify_keys(value)
      case value
      when Hash
        value.each_with_object({}) do |(key, nested), result|
          result[key.to_s] = deep_stringify_keys(nested)
        end
      when Array
        value.map { |item| deep_stringify_keys(item) }
      else
        value
      end
    end

    def format_errors(errors)
      errors.map { |error| format_error(error) }.join("\n")
    end

    def format_error(error)
      pointer = error["data_pointer"]
      pointer = "/" if pointer.nil? || pointer.empty?
      "#{pointer}: #{error_detail(error)}"
    end

    def error_detail(error)
      message = error["error"]
      return message if message.is_a?(String) && !message.empty?

      details = error["details"]
      return schemer_details_message(details) if details.is_a?(Hash)

      details || error["type"] || "validation failed"
    end

    def schemer_details_message(details)
      if details["missing_keys"]
        missing = Array(details["missing_keys"]).join(", ")
        return "missing required properties: #{missing}"
      end

      details.map { |key, value| "#{key}: #{value}" }.join(", ")
    end
  end
end
