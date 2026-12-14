// `bun test hooks/pi`: the extension's mapping and its rules, against a fake `qoop`.
import { beforeEach, expect, test } from "bun:test";
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const dir = mkdtempSync(join(tmpdir(), "qoop-pi-"));
const calls = join(dir, "calls");
// Reports are written down; `task rules` answers with what it was asked.
writeFileSync(
  join(dir, "qoop"),
  `#!/bin/sh\nif [ "$1" = task ]; then echo "rules: $*"; exit 0; fi\necho "$*" >> "${calls}"\n`,
);
chmodSync(join(dir, "qoop"), 0o755);
writeFileSync(calls, "");
process.env.PATH = `${dir}:${process.env.PATH}`;
process.env.QOOP_TERMINAL = "4";
process.env.QOOP_TOKEN = "t";
// The names of before the rename count too: a test run inside a qoop terminal has them.
delete process.env.QORO_TERMINAL;
delete process.env.QORO_TOKEN;

const { default: extension } = await import("./qoop.ts");

// The handlers the extension registers, by event.
const handlers: Record<string, (event: any, ctx: any) => any> = {};
extension({ on: (name: string, handler: any) => (handlers[name] = handler) });

const ctx = (idle = false) => ({
  cwd: dir,
  sessionManager: { getSessionId: () => "s-1" },
  isIdle: () => idle,
});

// The lines the fake qoop saw, once `count` of them are in (reports go out one at a time).
const sent = async (count: number) => {
  for (let i = 0; i < 100; i++) {
    const lines = readFileSync(calls, "utf8").trim().split("\n").filter(Boolean);
    if (lines.length >= count) return lines;
    await new Promise((r) => setTimeout(r, 20));
  }
  return readFileSync(calls, "utf8").trim().split("\n").filter(Boolean);
};

beforeEach(async () => {
  await new Promise((r) => setTimeout(r, 150));
  writeFileSync(calls, "");
});

test("it listens to the events it maps", () => {
  for (const name of [
    "session_start",
    "before_agent_start",
    "agent_start",
    "tool_call",
    "ui_prompt_start",
    "ui_prompt_end",
    "agent_settled",
    "session_shutdown",
  ]) {
    expect(typeof handlers[name]).toBe("function");
  }
});

test("a session opens, a prompt runs a tool, and it settles", async () => {
  handlers.session_start({ reason: "startup" }, ctx());
  const first = await handlers.before_agent_start({ messageType: "user", prompt: "fix\nthe build" }, ctx());
  handlers.agent_start({}, ctx());
  handlers.tool_call({ toolName: "bash", input: { command: "cargo test" } }, ctx());
  handlers.agent_settled({ aborted: false }, ctx(true));
  expect(await sent(4)).toEqual([
    "hook-report --agent pi --state starting --session-id s-1",
    "hook-report --agent pi --state working --visible-working --session-id s-1 --event user --label fix the build",
    "hook-report --agent pi --state working --visible-working --session-id s-1 --event tool --label bash cargo test",
    "hook-report --agent pi --state idle --visible-idle --session-id s-1 --event done",
  ]);
  // The session's rules go with its first prompt, a line about the task with the next.
  expect(first.message.content).toBe("rules: task rules");
  expect(first.message.display).toBe(false);
  const next = await handlers.before_agent_start({ messageType: "user", prompt: "again" }, ctx());
  expect(next.message.content).toBe("rules: task rules --turn --prompt -");
});

// Pi draws its Working line at the run's start, after every `before_agent_start` handler
// (this one waits up to 2 s on `qoop task rules`). Until then the screen reads idle, so a
// working reported earlier was undone by the screen, and `qoop prompt --wait` returned at once.
test("a prompt reads working once its run starts, not before", async () => {
  await handlers.before_agent_start({ messageType: "user", prompt: "go" }, ctx());
  await new Promise((r) => setTimeout(r, 200));
  expect(readFileSync(calls, "utf8")).toBe("");
  handlers.agent_start({}, ctx());
  expect(await sent(1)).toEqual([
    "hook-report --agent pi --state working --visible-working --session-id s-1 --event user --label go",
  ]);
});

test("an extension's dialog is blocked until it closes", async () => {
  handlers.ui_prompt_start({ kind: "confirm" }, ctx());
  handlers.ui_prompt_end({ kind: "confirm" }, ctx(false));
  handlers.ui_prompt_start({ kind: "select" }, ctx());
  handlers.ui_prompt_end({ kind: "select" }, ctx(true));
  const lines = await sent(4);
  expect(lines[0]).toBe("hook-report --agent pi --state blocked --visible-blocker --session-id s-1 --event blocked --label question");
  expect(lines[1]).toContain("--state working");
  expect(lines[3]).toContain("--state idle");
});

test("an aborted run is idle with no done", async () => {
  handlers.agent_settled({ aborted: true }, ctx(true));
  handlers.session_shutdown({ reason: "quit" }, ctx(true));
  expect(await sent(2)).toEqual([
    "hook-report --agent pi --state idle --visible-idle --session-id s-1",
    "hook-report --agent pi --state idle --visible-idle --session-id s-1",
  ]);
});

test("outside a qoop terminal nothing is reported or asked", async () => {
  const terminal = process.env.QOOP_TERMINAL;
  delete process.env.QOOP_TERMINAL;
  try {
    handlers.tool_call({ toolName: "bash", input: {} }, ctx());
    expect(await handlers.before_agent_start({ messageType: "user", prompt: "x" }, ctx())).toBeUndefined();
    await new Promise((r) => setTimeout(r, 200));
    expect(readFileSync(calls, "utf8")).toBe("");
  } finally {
    process.env.QOOP_TERMINAL = terminal;
  }
});
