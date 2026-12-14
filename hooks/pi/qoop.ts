// qoop hook for pi (extension).
//
// Install: `qoop hooks install pi`, or copy this file into `~/.pi/agent/extensions/`
// (`$PI_CODING_AGENT_DIR/extensions/` when set), with `qoop` on PATH. Reports go through
// `qoop hook-report`, which reads the terminal and token the daemon put in the
// environment. Outside a qoop terminal every report is a silent no-op and the screen
// reading keeps working with no hooks installed.
//
// Events read (https://pi.dev, `docs/extensions.md`):
//   session_start        the session opened: starting, with its id
//   before_agent_start   a run starts from a prompt: its head is kept
//   agent_start          the run starts: working, with that head (pi draws its Working
//                        line now, after every before_agent_start handler; reported
//                        earlier, the screen still at rest read idle over it)
//   tool_call            a tool starts (the label)
//   ui_prompt_start/end  an extension's dialog waits on the person, then does not
//   agent_settled        pi will not continue by itself: idle
//   session_shutdown     the session closes: idle
//
// The session id (`ctx.sessionManager.getSessionId()`) travels as `--session-id`, which
// is what lets a tab come back to this conversation after a restart.
//
// The short rules for recording a task (`qoop task rules`) are asked for when the session
// opens and given to the model with its first prompt, then one line about the task with
// every later one (`--turn`), as a message pi keeps out of the transcript view.

import { execFile } from "node:child_process";

const LABEL_MAX = 120;

// The report in flight, so the next one waits for it.
let queue: Promise<void> = Promise.resolve();

// The rules asked for at session start, given with the first prompt.
let opening: Promise<string> | undefined;

// The prompt of the run about to start, reported when it does.
let prompted: string | undefined;

function inTab(): boolean {
  // A terminal started before the rename carries the old names.
  return Boolean(
    (process.env.QOOP_TERMINAL || process.env.QORO_TERMINAL) &&
      (process.env.QOOP_TOKEN || process.env.QORO_TOKEN),
  );
}

function visibleFlag(state: string): string[] {
  if (state === "blocked") return ["--visible-blocker"];
  if (state === "idle") return ["--visible-idle"];
  if (state === "working") return ["--visible-working"];
  return [];
}

// One line, no control characters, cut to the length the daemon keeps.
function clean(text: unknown): string {
  if (typeof text !== "string") return "";
  return text
    .replace(/[\u0000-\u001f\u007f]+/g, " ")
    .trim()
    .slice(0, LABEL_MAX);
}

function sessionOf(ctx: any): string {
  try {
    const id = ctx?.sessionManager?.getSessionId?.();
    return typeof id === "string" ? id : "";
  } catch {
    return "";
  }
}

export function report(
  state: string,
  { session, event, label }: { session?: string; event?: string; label?: string } = {},
): void {
  if (!inTab()) return;
  const args = ["hook-report", "--agent", "pi", "--state", state, ...visibleFlag(state)];
  if (session) args.push("--session-id", session);
  if (event) {
    args.push("--event", event);
    const text = clean(label);
    if (text) args.push("--label", text);
  }
  // One report at a time, in event order: two started together could reach the daemon the
  // other way round, and the later state would be the stale one.
  queue = queue.then(
    () =>
      new Promise<void>((done) => {
        execFile("qoop", args, { timeout: 5000 }, () => done());
      }),
  );
}

// `qoop task rules`, run where the agent works; empty on any failure.
function rules(cwd: string | undefined, extra: string[], prompt = ""): Promise<string> {
  if (!inTab()) return Promise.resolve("");
  return new Promise((done) => {
    try {
      const child = execFile(
        "qoop",
        ["task", "rules", ...extra],
        { timeout: 2000, cwd: cwd || undefined },
        (error, stdout) => done(error ? "" : String(stdout).trim()),
      );
      child.stdin?.end(prompt);
    } catch {
      done("");
    }
  });
}

function toolLabel(event: any): string {
  const input = event?.input ?? {};
  const detail = [input.command, input.path, input.file_path, input.pattern, input.url].find(
    (value) => typeof value === "string" && value,
  );
  return [event?.toolName, detail].filter(Boolean).join(" ");
}

export default function (pi: any) {
  pi.on("session_start", (_event: any, ctx: any) => {
    report("starting", { session: sessionOf(ctx) });
    opening = rules(ctx?.cwd, []);
  });
  pi.on("before_agent_start", async (event: any, ctx: any) => {
    const prompt = event?.messageType === "user" && typeof event.prompt === "string" ? event.prompt : "";
    prompted = prompt;
    // The rules of the session's opening go with its first prompt, a line about the task with
    // every later one: given once, the rules were read and then not followed.
    const first = opening;
    opening = undefined;
    const text = first
      ? await first
      : await rules(ctx?.cwd, prompt ? ["--turn", "--prompt", "-"] : ["--turn"], prompt);
    if (!text) return;
    return { message: { customType: "qoop", content: text, display: false } };
  });
  pi.on("agent_start", (_event: any, ctx: any) => {
    const label = prompted;
    prompted = undefined;
    report("working", { session: sessionOf(ctx), event: "user", label });
  });
  pi.on("tool_call", (event: any, ctx: any) => {
    report("working", { session: sessionOf(ctx), event: "tool", label: toolLabel(event) });
  });
  pi.on("ui_prompt_start", (_event: any, ctx: any) => {
    report("blocked", { session: sessionOf(ctx), event: "blocked", label: "question" });
  });
  pi.on("ui_prompt_end", (_event: any, ctx: any) => {
    report(ctx?.isIdle?.() ? "idle" : "working", { session: sessionOf(ctx) });
  });
  pi.on("agent_settled", (event: any, ctx: any) => {
    report("idle", { session: sessionOf(ctx), event: event?.aborted ? undefined : "done" });
  });
  pi.on("session_shutdown", (_event: any, ctx: any) => {
    report("idle", { session: sessionOf(ctx) });
  });
}
