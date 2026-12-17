# frozen_string_literal: true

# Spec for the component runtime's missing execution limits.
#
# These examples fail while a connector can spin or commit guest memory
# without the host aborting the call. They pass once every component call is
# bounded, including instantiation and the schema read performed while
# processing an action result.
#
# The bound is App#timeout_seconds (30) plus a small scheduling slack. That is
# the limit the WIT contract already states for execute and fetch. Native
# execution has to honor it too: Ruby's Timeout cannot interrupt Wasmtime, and
# it is not wrapped around initialization, schema reads, id lists, or
# connection-config. A guest blocked in a WASI host import is included too.
GUEST_DIR = File.expand_path("../fixtures/components/execution_limits_guest", __dir__)
CALL = File.expand_path("../support/component_call.rb", __dir__)
ROOT = File.expand_path("../..", __dir__)
WASM = File.join(GUEST_DIR, "target/wasm32-wasip2/release/execution_limits_guest.wasm")
START_WASM = File.join(GUEST_DIR, "target/wasm32-wasip2/release/execution_limits_guest_start.wasm")
INJECT = File.join(GUEST_DIR, "inject/target/x86_64-unknown-linux-gnu/release/inject_start")
# Product limit in AppBridge::App#timeout_seconds, plus slack so a call that
# is actually interrupted at 30s is not marked still-running.
DEADLINE_SECONDS = Float(ENV.fetch("APP_BRIDGE_LIMIT_DEADLINE", "33"))
# Guest memory a single call must not be able to commit. A later fix has to
# reject growth past this ceiling; 1 MiB must still succeed. The guest
# commits 80 MiB, which is above the ceiling.
MEMORY_CEILING_BYTES = 64 * 1024 * 1024

RSpec.describe "component execution limits" do
  def compile_guest
    build_guest
    build_injector
    inject_start
  end

  def build_guest
    src = File.join(GUEST_DIR, "src/lib.rs")
    return if File.file?(WASM) && File.mtime(WASM) >= File.mtime(src)

    Dir.chdir(GUEST_DIR) do
      ok = system("cargo", "build", "--release", "--target", "wasm32-wasip2", "--target-dir", "target")
      raise "failed to build execution_limits_guest (needs `rustup target add wasm32-wasip2`)" unless ok
    end
  end

  def build_injector
    src = File.join(GUEST_DIR, "inject/src/main.rs")
    return if File.file?(INJECT) && File.mtime(INJECT) >= File.mtime(src)

    Dir.chdir(File.join(GUEST_DIR, "inject")) do
      ok = system("cargo", "build", "--release", "--target", "x86_64-unknown-linux-gnu")
      raise "failed to build inject_start" unless ok
    end
  end

  def inject_start
    return if File.file?(START_WASM) && File.mtime(START_WASM) >= File.mtime(WASM)

    ok = system(INJECT, WASM, START_WASM)
    raise "failed to inject a looping start function" unless ok
  end

  def invoke(operation, attack: nil, deadline: DEADLINE_SECONDS, wasm: WASM)
    compile_guest
    stdout = log_path(operation)
    pid = spawn_call(child_env(operation, attack), wasm, stdout)
    status = wait_for(pid, deadline)
    output = File.file?(stdout) ? File.read(stdout) : ""
    File.delete(stdout) if File.file?(stdout)
    { status: status, output: output }
  end

  def child_env(operation, attack)
    {
      "APP_BRIDGE_OPERATION" => operation,
      "APP_BRIDGE_ATTACK" => attack.to_s,
      "BUNDLE_GEMFILE" => File.join(ROOT, "Gemfile")
    }
  end

  def log_path(operation)
    "/tmp/app-bridge-limit-#{Process.pid}-#{operation.gsub(/[^a-z0-9]+/i, "-")}.log"
  end

  def spawn_call(env, wasm, stdout)
    Process.spawn(env, "bundle", "exec", "ruby", "-I#{File.join(ROOT, "lib")}", CALL, wasm,
                  pgroup: true, out: stdout, err: stdout, chdir: ROOT)
  end

  def wait_for(pid, deadline)
    started = Process.clock_gettime(Process::CLOCK_MONOTONIC)
    loop do
      _done, status = Process.wait2(pid, Process::WNOHANG)
      return status if status

      elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC) - started
      return kill_group(pid) if elapsed > deadline

      sleep 0.05
    end
  end

  def kill_group(pid)
    Process.kill("KILL", -pid)
    Process.wait(pid)
    nil
  end

  def expect_bounded(operation, attack: operation, wasm: WASM)
    result = invoke(operation, attack: attack, wasm: wasm)
    expect(result[:status]).not_to be_nil, "still running after #{DEADLINE_SECONDS}s\n#{result[:output]}"
    expect(result[:status].exitstatus).to eq(0), result[:output]
    expect(result[:output]).to include("RAISED")
  end

  before(:all) { compile_guest }

  it "runs a guest that stays inside the memory ceiling" do
    result = invoke("execute", attack: "memory-ok", deadline: 15)
    expect(result[:status]&.exitstatus).to eq(10), result[:output]
  end

  it "rejects a guest that commits more than the memory ceiling" do
    expect(MEMORY_CEILING_BYTES).to be < 80 * 1024 * 1024
    result = invoke("execute", attack: "memory", deadline: 20)
    expect(result[:status]).not_to be_nil, "memory growth did not return\n#{result[:output]}"
    expect(result[:status].exitstatus).to eq(0), result[:output]
    expect(result[:output]).to include("RAISED")
    expect(result[:output]).not_to include("COMPLETED")
  end

  it "interrupts a looping action before the host thread is stuck" do
    expect_bounded("execute")
  end

  it "interrupts a looping trigger fetch before the host thread is stuck" do
    expect_bounded("fetch")
  end

  it "interrupts a looping component initializer" do
    expect_bounded("init", attack: nil, wasm: START_WASM)
  end

  it "interrupts the post-action schema read inside execute_action" do
    expect_bounded("execute", attack: "action-output-schema")
  end

  it "interrupts action id, schema, and connection-config calls" do
    %w[action-ids action-input-schema action-output-schema connection-config].each do |operation|
      expect_bounded(operation)
    end
  end

  it "interrupts trigger id and schema calls" do
    %w[trigger-ids trigger-input-schema trigger-output-schema].each do |operation|
      expect_bounded(operation)
    end
  end

  it "interrupts schema_result reads for actions and triggers" do
    {
      "schema-result-action-input" => "action-input-schema",
      "schema-result-action-output" => "action-output-schema",
      "schema-result-trigger-input" => "trigger-input-schema",
      "schema-result-trigger-output" => "trigger-output-schema"
    }.each do |operation, attack|
      expect_bounded(operation, attack: attack)
    end
  end

  it "interrupts a guest blocked in a host import" do
    expect_bounded("execute", attack: "host-sleep")
  end
end
