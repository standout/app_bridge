# frozen_string_literal: true

require "spec_helper"

RSpec.describe AppBridge::TriggerNowConfigValidator do
  let(:valid_config) do
    {
      "$schema" => "https://json-schema.org/draft/2020-12/schema",
      type: "object",
      additionalProperties: false,
      properties: {
        since: {
          type: "string",
          format: "date-time",
          title: "Since"
        }
      }
    }
  end

  describe ".validate!" do
    it "accepts an empty object" do
      expect { described_class.validate!({}) }.not_to raise_error
    end

    it "accepts a valid trigger-now-config" do
      expect { described_class.validate!(valid_config) }.not_to raise_error
    end

    it "accepts symbol-keyed hashes the same as JSON strings" do
      json = JSON.generate(valid_config)

      expect { described_class.validate!(valid_config) }.not_to raise_error
      expect { described_class.validate!(json) }.not_to raise_error
    end

    it "raises TriggerNowConfigError for non-object roots" do
      expect { described_class.validate!([]) }
        .to raise_error(AppBridge::TriggerNowConfigError, /must be a JSON object/)
    end

    it "raises TriggerNowConfigError for invalid JSON strings" do
      expect { described_class.validate!("not-json") }
        .to raise_error(AppBridge::TriggerNowConfigError, /Invalid trigger-now-config JSON/)
    end

    it "raises TriggerNowConfigError for unknown top-level keys" do
      expect { described_class.validate!({ type: "object", foo: 1 }) }
        .to raise_error(AppBridge::TriggerNowConfigError) do |error|
          expect(error.message).to match(/foo|additional/)
        end
    end

    it "raises TriggerNowConfigError when type is not object" do
      expect { described_class.validate!({ type: "string" }) }
        .to raise_error(AppBridge::TriggerNowConfigError, /type/)
    end
  end
end
