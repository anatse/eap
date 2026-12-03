import { Markdown } from "@/components/Markdown";
import { highlightMatches } from "./format";
import { parseScenarioSteps } from "./scenario";

const TAG_STYLE: Record<string, string> = {
  // Alpha-tinted chips, not solid pastels: the *-100 solids were tuned
  // for the light theme only and glare in the dark one. The same hue at
  // /15 over the surface reads calm in both themes.
  GIVEN: "bg-violet-500/15 text-violet-700 dark:text-violet-300",
  WHEN: "bg-sky-500/15 text-sky-700 dark:text-sky-300",
  THEN: "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300",
  AND: "bg-muted text-muted-foreground",
  BUT: "bg-amber-500/15 text-amber-700 dark:text-amber-300",
};

/// A scenario as a plaque: soft background, coloured left edge, its keywords as tags.
/// Only the presentation changes -- every line of the scenario text is shown.
export function ScenarioPlaque({ name, text, query = "" }: { name: string; text: string; query?: string }) {
  const steps = parseScenarioSteps(text);
  return (
    <figure className="rounded-md border-l-4 border-l-sky-600/50 bg-muted/40 px-3 py-2" aria-label={name}>
      <figcaption className="mb-1.5 text-sm font-medium">{highlightMatches(name, query)}</figcaption>
      <ul className="flex flex-col gap-1">
        {steps.map((step, index) => (
          <li key={index} className="grid grid-cols-[3.75rem_minmax(0,1fr)] items-baseline gap-2 text-sm">
            {step.keyword ? (
              <span className={`inline-flex justify-center rounded px-1.5 py-0.5 font-mono text-[11px] font-semibold ${TAG_STYLE[step.keyword] ?? "bg-muted text-muted-foreground"}`}>{step.keyword}</span>
            ) : (
              <span />
            )}
            {query ? (
              <span className="whitespace-pre-wrap">{highlightMatches(step.text, query)}</span>
            ) : (
              <Markdown className="[&_p]:my-0">{step.text}</Markdown>
            )}
          </li>
        ))}
      </ul>
    </figure>
  );
}
