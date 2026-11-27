export type BuildLogLevel = "error" | "warning" | "normal";

export interface BuildLogRecord {
  text: string;
  level: BuildLogLevel;
}

type BuildLogChannel = "stdout" | "stderr";

function normalizedLevel(value: unknown): BuildLogLevel | undefined {
  if (typeof value !== "string") return undefined;
  switch (value.trim().toLowerCase()) {
    case "error":
    case "fatal":
      return "error";
    case "warn":
    case "warning":
      return "warning";
    case "info":
    case "debug":
    case "trace":
      return "normal";
    default:
      return undefined;
  }
}

function runnerLevel(line: string): BuildLogLevel | undefined {
  const structured = line.trimStart();
  if (structured.startsWith("{")) {
    try {
      const parsed: unknown = JSON.parse(structured);
      if (parsed && typeof parsed === "object") {
        const fields = parsed as Record<string, unknown>;
        const explicit = normalizedLevel(fields.level) ?? normalizedLevel(fields.severity);
        if (explicit) return explicit;
      }
    } catch {
      // A malformed JSON-looking line remains plain log text.
    }
  }

  const marker = /^(?:\[)?(ERROR|WARN(?:ING)?|INFO|DEBUG|TRACE)(?=$|\]|\s*:|\s)/i.exec(line);
  if (!marker) return undefined;
  return normalizedLevel(marker[1]);
}

function inferredLevel(line: string, channel?: BuildLogChannel): BuildLogLevel {
  if (channel === "stderr") return "error";
  if (channel === "stdout") return "normal";

  if (/^(?:error|fail|fatal|panic)\b/i.test(line)) return "error";
  if (/^(?:warn|warning)\b/i.test(line)) return "warning";
  return "normal";
}

// Split the stored log into records and apply the two-stage rule from
// openspec/changes/build-log-console/design.md B8.
export function parseBuildLog(log: string, channel?: BuildLogChannel): BuildLogRecord[] {
  const lines = log.split(/\r?\n/);
  if (lines.at(-1) === "") lines.pop();
  return lines.map((text) => ({
    text,
    level: runnerLevel(text) ?? inferredLevel(text, channel),
  }));
}
