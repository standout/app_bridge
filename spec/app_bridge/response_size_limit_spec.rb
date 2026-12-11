# frozen_string_literal: true

require "tmpdir"

# These examples are the spec for the host limits on connector output.
# They fail while action output is parsed or uploaded before the 64 kB
# check, and while trigger events are returned with no per-event limit.
RESPONSE_LIMIT = 64 * 1024

RSpec.describe "connector response size limits" do
  let(:components_path) { File.join(__dir__, "..", "fixtures", "components") }
  let(:component_path) { File.join(components_path, "rust_app.wasm") }
  let(:app) { AppBridge::App.new(component_path) }
  let(:connection) { AppBridge::Connection.new("1", "Connector", "{}") }
  let(:uploads) { [] }
  let(:upload_dir) { Dir.mktmpdir("app-bridge-uploads") }
  let(:oversized_parses) { [] }

  def action_context(action_id, input)
    AppBridge::ActionContext.new(action_id, connection, JSON.generate(input))
  end

  def trigger_context
    AppBridge::TriggerContext.new("new-todos", connection, "store", "{}")
  end

  def encode64(body)
    [body].pack("m0")
  end

  def file_payload(body)
    {
      "base64" => encode64(body),
      "content_type" => "application/octet-stream",
      "filename" => "payload.bin"
    }
  end

  def track_oversized_parses
    allow(JSON).to receive(:parse).and_wrap_original do |original, source, *args|
      oversized_parses << source if source.is_a?(String) && source.size > RESPONSE_LIMIT
      original.call(source, *args)
    end
  end

  before do
    AppBridge.file_uploader = lambda do |file_data|
      path = File.join(upload_dir, "#{uploads.size}-#{file_data["filename"]}")
      File.binwrite(path, file_data["base64"].to_s)
      uploads << { "path" => path, "bytes" => file_data["base64"].to_s.size }
      "blob-#{uploads.size}"
    end
  end

  after do
    FileUtils.remove_entry(upload_dir) if upload_dir && File.directory?(upload_dir)
    # rubocop:disable Style/NilLambda
    AppBridge.file_uploader = ->(_) { nil }
    # rubocop:enable Style/NilLambda
  end

  describe "action output" do
    it "rejects connector file output over 64 kB before the uploader stores it" do
      raw = "A" * (48 * 1024)
      context = action_context(
        "file-normalize",
        { "source" => encode64(raw), "filename" => "big.bin" }
      )

      aggregate_failures do
        expect { app.execute_action(context) }
          .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
        expect(uploads).to be_empty
      end
    end

    it "rejects an oversized file field before upload when replacement would hide it" do
      body = "B" * (48 * 1024)
      serialized = JSON.generate({ "document" => file_payload(body), "note" => "ok" })
      expect(serialized.size).to be > RESPONSE_LIMIT

      allow(app).to receive(:action_output_schema).and_return(
        JSON.generate(
          "type" => "object",
          "properties" => {
            "document" => { "type" => "object", "format" => "file-output" },
            "note" => { "type" => "string" }
          }
        )
      )
      allow(app).to receive(:_rust_execute_action).and_return(
        AppBridge::ActionResponse.new(serialized)
      )

      expect { app.execute_action(action_context("file-normalize", { "source" => "QQ==" })) }
        .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
      expect(uploads).to be_empty
    end

    it "rejects a file field before upload even if the later size check would still fail" do
      serialized = JSON.generate(
        "document" => file_payload("C" * (48 * 1024)),
        "leftover" => "D" * (RESPONSE_LIMIT + 1)
      )

      allow(app).to receive(:action_output_schema).and_return(
        JSON.generate(
          "type" => "object",
          "properties" => {
            "document" => { "type" => "object", "format" => "file-output" },
            "leftover" => { "type" => "string" }
          }
        )
      )
      allow(app).to receive(:_rust_execute_action).and_return(
        AppBridge::ActionResponse.new(serialized)
      )

      expect { app.execute_action(action_context("http-get", { "url" => "https://example.test" })) }
        .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
      expect(uploads).to be_empty
    end

    it "rejects an array of oversized file-output values before any upload" do
      serialized = JSON.generate("files" => [file_payload("E" * (48 * 1024))])
      allow(app).to receive(:action_output_schema).and_return(
        JSON.generate(
          "type" => "object",
          "properties" => {
            "files" => {
              "type" => "array",
              "items" => { "type" => "object", "format" => "file-output" }
            }
          }
        )
      )
      allow(app).to receive(:_rust_execute_action).and_return(
        AppBridge::ActionResponse.new(serialized)
      )

      expect { app.execute_action(action_context("http-get", { "url" => "https://example.test" })) }
        .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
      expect(uploads).to be_empty
    end

    it "rejects a nested oversized file-output before any upload" do
      serialized = JSON.generate("doc" => { "attachment" => file_payload("F" * (48 * 1024)) })
      allow(app).to receive(:action_output_schema).and_return(
        JSON.generate(
          "type" => "object",
          "properties" => {
            "doc" => {
              "type" => "object",
              "properties" => {
                "attachment" => { "type" => "object", "format" => "file-output" }
              }
            }
          }
        )
      )
      allow(app).to receive(:_rust_execute_action).and_return(
        AppBridge::ActionResponse.new(serialized)
      )

      expect { app.execute_action(action_context("http-get", { "url" => "https://example.test" })) }
        .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
      expect(uploads).to be_empty
    end

    it "rejects oversized action JSON before parsing it" do
      serialized = JSON.generate("response" => { "blob" => "x" * (RESPONSE_LIMIT + 1) })
      expect(serialized.size).to be > RESPONSE_LIMIT
      track_oversized_parses
      allow(app).to receive(:_rust_execute_action).and_return(
        AppBridge::ActionResponse.new(serialized)
      )

      expect { app.execute_action(action_context("http-get", { "url" => "https://example.test" })) }
        .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
      expect(oversized_parses).to be_empty
      expect(uploads).to be_empty
    end

    it "rejects oversized action output that is not valid JSON before the parser scans it" do
      serialized = "x" * (RESPONSE_LIMIT + 1)
      track_oversized_parses
      allow(app).to receive(:_rust_execute_action).and_return(
        AppBridge::ActionResponse.new(serialized)
      )

      expect { app.execute_action(action_context("http-get", { "url" => "https://example.test" })) }
        .to raise_error(AppBridge::ActionResponseTooLargeError, /64 kB/)
      expect(oversized_parses).to be_empty
    end

    it "measures the action output it will parse, not a later read of that output" do
      small = JSON.generate("ok" => true)
      large = JSON.generate("document" => file_payload("G" * (48 * 1024)))
      reads = 0
      response = AppBridge::ActionResponse.new(small)
      allow(response).to receive(:serialized_output) do
        reads += 1
        reads == 1 ? small : large
      end
      allow(app).to receive(:_rust_execute_action).and_return(response)
      allow(app).to receive(:action_output_schema).and_return(
        JSON.generate(
          "type" => "object",
          "properties" => {
            "document" => { "type" => "object", "format" => "file-output" },
            "ok" => { "type" => "boolean" }
          }
        )
      )

      outcome = nil
      begin
        outcome = app.execute_action(action_context("file-normalize", { "source" => "QQ==" }))
      rescue AppBridge::ActionResponseTooLargeError
        outcome = nil
      end

      expect(uploads).to be_empty
      expect(outcome.serialized_output.size).to be <= RESPONSE_LIMIT if outcome
    end

    it "still returns a file output that fits in 64 kB" do
      context = action_context(
        "file-normalize",
        { "source" => encode64("hello"), "filename" => "hello.txt" }
      )

      response = app.execute_action(context)

      expect(uploads.size).to eq(1)
      expect(uploads.first["bytes"]).to be <= RESPONSE_LIMIT
      output = JSON.parse(response.serialized_output)
      expect(output["file"]).to eq("blob-1")
      expect(response.serialized_output.size).to be <= RESPONSE_LIMIT
    end
  end

  describe "trigger events" do
    it "rejects one oversized trigger event before parsing its payload" do
      serialized = JSON.generate("payload" => "y" * (RESPONSE_LIMIT + 1))
      expect(serialized.size).to be > RESPONSE_LIMIT
      track_oversized_parses
      events = [AppBridge::TriggerEvent.new("1", serialized)]
      allow(app).to receive(:_rust_fetch_events).and_return(
        AppBridge::TriggerResponse.new("ok", events)
      )

      expect { app.fetch_events(trigger_context) }
        .to raise_error(AppBridge::Error, /64 kB/)
      expect(oversized_parses).to be_empty
    end

    it "rejects 100 oversized trigger events" do
      events = Array.new(100) do |index|
        AppBridge::TriggerEvent.new(index.to_s, "z" * (RESPONSE_LIMIT + 1))
      end
      allow(app).to receive(:_rust_fetch_events).and_return(
        AppBridge::TriggerResponse.new("ok", events)
      )

      expect { app.fetch_events(trigger_context) }
        .to raise_error(AppBridge::Error, /64 kB/)
    end

    it "rejects a batch when only one event exceeds 64 kB" do
      events = [
        AppBridge::TriggerEvent.new("1", JSON.generate("n" => 1)),
        AppBridge::TriggerEvent.new("2", "q" * (RESPONSE_LIMIT + 1))
      ]
      allow(app).to receive(:_rust_fetch_events).and_return(
        AppBridge::TriggerResponse.new("ok", events)
      )

      expect { app.fetch_events(trigger_context) }
        .to raise_error(AppBridge::Error, /64 kB/)
    end

    it "accepts a trigger event of exactly 64 kB" do
      events = [AppBridge::TriggerEvent.new("1", "a" * RESPONSE_LIMIT)]
      allow(app).to receive(:_rust_fetch_events).and_return(
        AppBridge::TriggerResponse.new("ok", events)
      )

      response = app.fetch_events(trigger_context)

      expect(response.events.size).to eq(1)
      expect(response.events.first.serialized_data.size).to eq(RESPONSE_LIMIT)
    end
  end
end
