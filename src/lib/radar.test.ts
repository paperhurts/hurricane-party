import { describe, expect, it } from "vitest";
import { age, alertsStale, CLOCK_SLACK_MS, frameAt, issued, readout, siteChoices, STALE_MS, stackTop, type RadarStatus } from "./radar";

const centre = { label: "KJAX", site: "KJAX", zip: null, lat: 30.48, lon: -81.7, region: "CONUS", state: "FL" };
const at = Date.parse("2026-09-13T18:44:00Z");
const status = (over: Partial<RadarStatus>): RadarStatus => ({
  centre,
  frames: [],
  last_attempt_ms: null,
  last_ok_ms: null,
  last_error: null,
  alerts: [],
  alerts_ms: null,
  frame_size: [550, 1044],
  site_y: 188,
  ...over,
});
const tz = "America/New_York";

describe("the radar readout never lets cached data look current (#85)", () => {
  it("says how old a fresh loop is, and that it is live", () => {
    const r = readout(status({ frames: [{ time_ms: at - 2 * 60000, path: "a" }], last_attempt_ms: at, last_ok_ms: at }), at, tz);
    expect(r.state).toBe("live");
    expect(r.text).toBe("RADAR · KJAX · 14:42 EDT · 2m old · LIVE");
    expect(r.warn).toBe(false);
    expect(r.short).toBe("2M OLD");
  });

  it("goes stale past the line, in the warning colour", () => {
    const old = at - (4 * 60 + 12) * 60000;
    const r = readout(status({ frames: [{ time_ms: old, path: "a" }], last_attempt_ms: at, last_ok_ms: at }), at, tz);
    expect(STALE_MS).toBe(3600 * 1000);
    expect(r.state).toBe("stale");
    expect(r.text).toContain("4h 12m old · STALE");
    expect(r.short).toBe("4H12M OLD");
    expect(r.warn).toBe(true);
  });

  it("says OFFLINE when the last fetch failed, however young the loop", () => {
    const r = readout(
      status({ frames: [{ time_ms: at - 5 * 60000, path: "a" }], last_attempt_ms: at, last_ok_ms: at - 600000, last_error: "no route" }),
      at,
      tz,
    );
    expect(r.state).toBe("offline");
    expect(r.text).toMatch(/· OFFLINE$/);
    expect(r.warn).toBe(true);
  });

  // The audit of 2026-12-21: OFFLINE was told by which of two stamps was the
  // later, and a clock put back between them reversed the two.
  it("says OFFLINE when the last fetch failed, though the clock went back before it", () => {
    const day = 24 * 3600 * 1000;
    // A fetch worked at `at`. The machine lost power, came up a day behind
    // (a dead clock battery), and the next fetch found no network.
    const failedAt = at - day + 600000;
    const r = readout(
      status({ frames: [{ time_ms: at - 5 * 60000, path: "a" }], last_ok_ms: at, last_attempt_ms: failedAt, last_error: "no route" }),
      failedAt + 20000,
      tz,
    );
    expect(r.state).toBe("offline");
    expect(r.warn).toBe(true);
    expect(r.text).toBe("RADAR · KJAX · 14:39 EDT · age unknown · OFFLINE");
  });

  // What this holds is the rule as built, a time more than the slack ahead
  // of the clock. It does not hold that a slow clock is always caught: once
  // such a clock is within the slack of the newest frame nothing counts as
  // ahead of it, and the age is said again, short by as much as the clock is
  // slow (D208 says when).
  it("says age unknown, never just now or LIVE, when a time it has is more than the slack ahead of the clock (D208)", () => {
    const hours = 3600 * 1000;
    const frames = [{ time_ms: at - 2 * 60000, path: "a" }];
    // The clock reads three hours early and always has (two systems on one
    // machine that keep its clock hours apart), so the fetch stamps agree
    // with it and only the frame, timed by the service, is ahead.
    const slow = at - 3 * hours;
    const r = readout(status({ frames, last_attempt_ms: slow, last_ok_ms: slow }), slow, tz);
    expect(r.text).toBe("RADAR · KJAX · 14:42 EDT · age unknown · STALE");
    expect(r).toMatchObject({ state: "stale", warn: true, short: "AGE ?" });
    // The clock was put back after a fetch that worked, to before the fetch
    // but after the frame: the frame looks an hour old, and the stamp says
    // the clock cannot be trusted with that.
    const back = readout(status({ frames: [{ time_ms: at - 4 * hours, path: "a" }], last_attempt_ms: at, last_ok_ms: at }), at - 3 * hours, tz);
    expect(back.text).toMatch(/· age unknown · STALE$/);
    expect(back.warn).toBe(true);
    // The same when the stamp ahead is a failed fetch's: OFFLINE, and no age.
    const failed = readout(
      status({ frames: [{ time_ms: at - 4 * hours, path: "a" }], last_ok_ms: at - 4 * hours, last_attempt_ms: at, last_error: "no route" }),
      at - 3 * hours,
      tz,
    );
    expect(failed.text).toMatch(/· age unknown · OFFLINE$/);
    // A clock a little slow is still a clock: up to the slack the age is
    // said as before, and one millisecond past it is not.
    const near = (ahead: number) =>
      readout(status({ frames: [{ time_ms: at + ahead, path: "a" }], last_attempt_ms: at, last_ok_ms: at }), at, tz);
    expect(near(CLOCK_SLACK_MS).text).toMatch(/· just now · LIVE$/);
    expect(near(CLOCK_SLACK_MS)).toMatchObject({ state: "live", warn: false, short: "NOW" });
    expect(near(CLOCK_SLACK_MS + 1).text).toMatch(/· age unknown · STALE$/);
  });

  it("says the ZIP code when the loop is centred on one (#161)", () => {
    const zip = { label: "ZIP 32207", site: null, zip: "32207", lat: 30.2896, lon: -81.641, region: "CONUS", state: null };
    const r = readout(status({ centre: zip, frames: [{ time_ms: at - 2 * 60000, path: "a" }], last_attempt_ms: at, last_ok_ms: at }), at, tz);
    expect(r.text).toBe("RADAR · ZIP 32207 · 14:42 EDT · 2m old · LIVE");
    expect(readout(status({ centre: zip }), at).text).toBe("RADAR · ZIP 32207 · NO DATA · FETCHING");
  });

  it("says what is missing when there is nothing to draw", () => {
    expect(readout(null, at).text).toBe("RADAR · PICK YOUR RADAR IN SETTINGS");
    expect(readout(status({}), at).text).toBe("RADAR · KJAX · NO DATA · FETCHING");
    expect(readout(status({ last_attempt_ms: at, last_error: "offline" }), at)).toMatchObject({ state: "offline", warn: true });
  });

  it("counts minutes and hours", () => {
    expect(age(20000)).toBe("just now");
    expect(age(59 * 60000)).toBe("59m old");
    expect(age(125 * 60000)).toBe("2h 5m old");
  });

  it("calls alerts stale on the same line, and gives their issue time", () => {
    expect(alertsStale(status({ alerts_ms: at - 60000 }), at)).toBe(false);
    expect(alertsStale(status({ alerts_ms: at - STALE_MS - 1 }), at)).toBe(true);
    expect(alertsStale(status({}), at)).toBe(true);
    // Fetched at a time ahead of the clock: how old they are cannot be told.
    expect(alertsStale(status({ alerts_ms: at + CLOCK_SLACK_MS }), at)).toBe(false);
    expect(alertsStale(status({ alerts_ms: at + CLOCK_SLACK_MS + 1 }), at)).toBe(true);
    const a = { event: "Hurricane Warning", severity: "Extreme", headline: null, sent: "2026-09-13T14:05:00-04:00", expires: null };
    expect(issued(a, tz)).toBe("issued 14:05 EDT");
    expect(issued({ ...a, sent: null })).toBe("");
  });
});

describe("the radars to pick from", () => {
  const site = (id: string, name: string, state: string) => ({ id, name, state, lat: 0, lon: 0, region: "CONUS" });

  it("stand under their states, after the line for none", () => {
    const sites = [site("KTBW", "Tampa", "FL"), site("KBMX", "Birmingham", "AL"), site("KJAX", "Jacksonville", "FL")];
    expect(siteChoices(sites, "Pick…")).toEqual([
      { value: "", label: "Pick…" },
      { value: "KBMX", label: "KBMX — Birmingham", group: "AL" },
      { value: "KTBW", label: "KTBW — Tampa", group: "FL" },
      { value: "KJAX", label: "KJAX — Jacksonville", group: "FL" },
    ]);
    expect(siteChoices([], "Pick…")).toEqual([{ value: "", label: "Pick…" }]);
  });
});

describe("the loop", () => {
  it("steps through the frames slowly, holds the newest, and agrees across windows", () => {
    expect(frameAt(0, 0, false)).toBe(-1);
    expect(frameAt(123456, 5, true)).toBe(4);
    expect(frameAt(0, 5, false)).toBe(0);
    expect(frameAt(1000, 5, false)).toBe(2);
    // The newest holds for the hold steps, then it starts again.
    expect(frameAt(4500, 5, false)).toBe(4);
    expect(frameAt(5000, 5, false)).toBe(4);
    expect(frameAt(5500, 5, false)).toBe(0);
  });

  it("puts the windows in their classic order in the picture", () => {
    expect([stackTop("main"), stackTop("equalizer"), stackTop("playlist")]).toEqual([0, 116, 232]);
  });
});
