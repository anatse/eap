/// The start time of a task is stored and shown in UTC by the platform, but a person picks it on their own clock: "tonight at 02:00"
/// means 02:00 where they sit. These helpers keep the two apart -- the picker works in local time, the API gets an instant, and
/// the page shows both so that nobody has to convert.

/// The hour of the night the presets aim at.
export const NIGHT_HOUR = 2;

/// The next `NIGHT_HOUR`:00 on the local clock, strictly after `now`. At 23:00 it is the coming night, at 01:00 it is in an hour.
export function nextNight(now: Date): Date {
  const night = new Date(now);
  night.setHours(NIGHT_HOUR, 0, 0, 0);
  if (night.getTime() <= now.getTime()) night.setDate(night.getDate() + 1);
  return night;
}

/// The night after `nextNight`: a calendar day later on the local clock (so a change of clock does not shift the hour).
export function followingNight(now: Date): Date {
  const night = nextNight(now);
  night.setDate(night.getDate() + 1);
  return night;
}

function pad(n: number): string {
  return String(n).padStart(2, "0");
}

/// The value an `<input type="datetime-local">` takes: local date and time, no zone, minutes.
export function toLocalInput(date: Date): string {
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/// The instant the platform is given for what the picker holds; `null` for an empty or unreadable value.
export function toApiTime(localInput: string): string | null {
  if (!localInput) return null;
  const date = new Date(localInput);
  return Number.isNaN(date.getTime()) ? null : date.toISOString();
}

/// "HH:MM" in UTC of an instant.
export function utcClock(iso: string): string {
  return new Date(iso).toISOString().slice(11, 16);
}

/// The instant on the viewer's clock, with the date, for a line that also names its UTC time.
export function localStamp(iso: string, locale?: string): string {
  return new Date(iso).toLocaleString(locale, { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}
