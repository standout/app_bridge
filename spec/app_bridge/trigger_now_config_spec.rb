# frozen_string_literal: true

RSpec.describe "v7 trigger-now-config API" do
  let(:component_path) { File.join(__dir__, "..", "fixtures", "components", "rust_app_v7.wasm") }
  let(:app) { AppBridge::App.new(component_path, environment_variables: {}) }

  describe "v7 component (built against WIT 7.0.0)" do
    it "reports wit version 7.0.0" do
      expect(app.wit_version).to eq("7.0.0")
    end

    it "reports trigger-now-config as supported" do
      expect(app.trigger_now_config_supported?).to be(true)
    end

    it "returns validated scalar trigger-now-config for a wired trigger" do
      config = JSON.parse(app.trigger_now_config("with-since"))

      expect(config["type"]).to eq("object")
      expect(config.dig("properties", "since", "type")).to eq("string")
      expect(config.dig("properties", "since", "format")).to eq("date-time")
      expect(config.dig("properties", "status", "enum")).to eq(%w[open closed])
    end

    it "normalizes blank export to an empty object" do
      expect(app.trigger_now_config("blank")).to eq("{}")
      expect(app.trigger_now_config("unused")).to eq("{}")
    end

    it "raises TriggerNowConfigError for non-object JSON roots" do
      expect { app.trigger_now_config("invalid-root") }
        .to raise_error(AppBridge::TriggerNowConfigError, /must be a JSON object/)
    end

    it "rejects property schemas that omit type (non-scalar anyOf bypass)" do
      expect { app.trigger_now_config("missing-type") }
        .to raise_error(AppBridge::TriggerNowConfigError, /type|missing required/)
    end

    it "passes trigger-now-input through fetch_events" do
      connection = AppBridge::Connection.new("1", "Acme", "{}")
      context = AppBridge::TriggerContext.new(
        "with-since",
        connection,
        "store",
        "{}",
        '{"since":"2026-03-15T13:30:00Z"}'
      )

      response = app.fetch_events(context)

      expect(response.store).to eq('{"since":"2026-03-15T13:30:00Z"}')
    end
  end

  describe "pre-v7 component without trigger-now-config" do
    let(:v6_path) { File.join(__dir__, "..", "fixtures", "components", "rust_app_v6.wasm") }
    let(:app) { AppBridge::App.new(v6_path, environment_variables: {}) }

    it "reports trigger-now-config as not supported" do
      expect(app.trigger_now_config_supported?).to be(false)
    end

    it "returns {} without calling into the component" do
      expect(app.trigger_now_config("example")).to eq("{}")
    end
  end
end
