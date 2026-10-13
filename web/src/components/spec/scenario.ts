// Scenarios of a requirement as steps (WHEN / THEN / AND ...) for the plaque view (REQ-SVW-006).
// Pure, and lossless: the plaque only changes presentation, so every line of the
// scenario text ends up in some step -- a line the parser does not recognise stays as a
// keyword-less step instead of being dropped.

export interface ScenarioStep {
  /// `WHEN`, `THEN`, `AND`, `GIVEN`, ... as written between `**`; null for a line without one.
  keyword: string | null;
  text: string;
}

export interface ScenarioBlock {
  name: string;
  text: string;
}

const STEP = /^\s*[-*]\s+\*\*([A-Z]{2,8})\*\*:?\s*(.*)$/;

export function parseScenarioSteps(text: string): ScenarioStep[] {
  const steps: ScenarioStep[] = [];
  for (const raw of text.replace(/\r\n?/g, "\n").split("\n")) {
    if (raw.trim() === "") continue;
    const match = STEP.exec(raw);
    if (match) {
      steps.push({ keyword: match[1]!, text: match[2]!.trim() });
    } else if (steps.length > 0) {
      // A continuation of the previous step (wrapped or nested line).
      const last = steps[steps.length - 1]!;
      last.text = `${last.text}\n${raw.trim()}`.trim();
    } else {
      steps.push({ keyword: null, text: raw.trim() });
    }
  }
  return steps;
}

/// A requirement text as the platform stores a change's delta: the requirement's
/// own prose followed by `#### Scenario: <name>` blocks. The prose and each block
/// come back separately; headings of other kinds end a block and are not scenarios.
export function splitRequirementText(text: string): { body: string; scenarios: ScenarioBlock[] } {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const body: string[] = [];
  const scenarios: { name: string; lines: string[] }[] = [];
  let current: { name: string; lines: string[] } | null = null;
  let inFence = false;
  for (const line of lines) {
    if (/^\s*(```|~~~)/.test(line)) inFence = !inFence;
    const heading = inFence ? null : /^#{1,6}\s+(.*)$/.exec(line);
    if (heading) {
      const scenario = /^Scenario:\s*(.*)$/i.exec(heading[1]!);
      if (scenario && /^#{3,5}\s/.test(line)) {
        current = { name: scenario[1]!.trim(), lines: [] };
        scenarios.push(current);
        continue;
      }
      current = null;
    }
    (current ? current.lines : body).push(line);
  }
  return {
    body: body.join("\n").trim(),
    scenarios: scenarios.map((s) => ({ name: s.name, text: s.lines.join("\n").trim() })),
  };
}
