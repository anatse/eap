import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { followingNight, localStamp, nextNight, toApiTime, toLocalInput, utcClock } from "@/lib/startTime";

/// The start time of a task as a person picks it: a date and time on their own clock, two presets for the night, and a line
/// that says what the choice is in UTC -- the platform's clock, and the one every other line of the page uses. `value` is the
/// picker's own text ("" for no time); the caller turns it into an instant with `toApiTime`.
export function StartTimeFields({ value, onChange }: { value: string; onChange: (next: string) => void }) {
  const { t } = useTranslation();
  const instant = toApiTime(value);
  return (
    <div className="flex flex-col gap-2" data-testid="start-time-fields">
      <label className="text-sm text-muted-foreground" htmlFor="start-time-input">
        {t("repo_tasks_page.start_time.label")}
      </label>
      <div className="flex flex-wrap items-center gap-2">
        <Input id="start-time-input" type="datetime-local" className="w-auto" value={value} onChange={(e) => onChange(e.target.value)} />
        <Button type="button" variant="outline" size="sm" onClick={() => onChange(toLocalInput(nextNight(new Date())))}>
          {t("repo_tasks_page.start_time.tonight")}
        </Button>
        <Button type="button" variant="outline" size="sm" onClick={() => onChange(toLocalInput(followingNight(new Date())))}>
          {t("repo_tasks_page.start_time.tomorrow")}
        </Button>
        {value && (
          <Button type="button" variant="ghost" size="sm" onClick={() => onChange("")}>
            {t("repo_tasks_page.start_time.clear")}
          </Button>
        )}
      </div>
      <p className="text-xs text-muted-foreground" data-testid="start-time-hint">
        {instant ? t("repo_tasks_page.start_time.hint", { local: localStamp(instant), utc: utcClock(instant) }) : t("repo_tasks_page.start_time.placeholder")}
      </p>
    </div>
  );
}
