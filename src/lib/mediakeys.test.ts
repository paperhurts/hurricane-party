import { beforeEach, describe, expect, it, vi } from "vitest";

const { invoke, listen } = vi.hoisted(() => ({
  invoke: vi.fn((_cmd: string, _args?: unknown): Promise<unknown> => Promise.resolve(null)),
  listen: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen }));
import { holdKeys, type Showing } from "./mediakeys";

const settled = () => new Promise((r) => setTimeout(r));

describe("the media keys, where the engine gives them to the page", () => {
  let say: (s: Showing) => void;
  const off = vi.fn();
  beforeEach(() => {
    vi.stubGlobal("MediaMetadata", class { constructor(readonly said: object) {} });
    invoke.mockClear();
    off.mockClear();
    listen.mockImplementation((_event: string, heard: (e: { payload: Showing }) => void) => {
      say = (payload) => heard({ payload });
      return Promise.resolve(off);
    });
  });

  it("go to Rust by the names it knows them by, play and pause among them", () => {
    const handlers = new Map<string, () => void>();
    holdKeys({ metadata: null, setActionHandler: (a, h) => void handlers.set(a, h as () => void) });
    for (const press of handlers.values()) press();
    // `MediaKey` in platform/mod.rs, lower case.
    expect(invoke.mock.calls.filter(([cmd]) => cmd === "media_key")).toEqual(
      ["play", "pause", "stop", "next", "previous"].map((key) => ["media_key", { key }]),
    );
  });

  it("are passed on for the actions there are when one is not known", () => {
    const known: string[] = [];
    holdKeys({
      metadata: null,
      setActionHandler: (a) => {
        if (a === "stop") throw new TypeError("no such action");
        known.push(a);
      },
    });
    expect(known).toEqual(["play", "pause", "nexttrack", "previoustrack"]);
  });

  it("wear what Rust says is on: at the start, at each change, and nothing once there is nothing", async () => {
    invoke.mockImplementation((cmd) =>
      Promise.resolve(cmd === "media_shown" ? { title: "A Song", artist: "Someone" } : null),
    );
    const session: { metadata: MediaMetadata | null; setActionHandler: () => void } = {
      metadata: null,
      setActionHandler: () => {},
    };
    const stop = holdKeys(session);
    await settled();
    expect(session.metadata).toEqual({ said: { title: "A Song", artist: "Someone" } });
    say({ title: "A Film", artist: "" });
    expect(session.metadata).toEqual({ said: { title: "A Film", artist: "" } });
    say(null);
    expect(session.metadata).toBeNull();
    stop();
    await settled();
    expect(off).toHaveBeenCalled();
  });
});
