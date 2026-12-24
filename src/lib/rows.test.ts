import { describe, expect, it } from "vitest";
import { addPlan, between, placeFor, rowKey, type Drawn } from "./rows";

describe("a row is named by itself (#252)", () => {
  it("tells two copies of one track apart", () => {
    expect(rowKey({ id: 5, item: 1 })).not.toBe(rowKey({ id: 5, item: 2 }));
  });

  it("keys a row with no id of its own by its track", () => {
    expect(rowKey({ id: 5, item: null })).toBe("m5");
    expect(rowKey({ id: 5, item: 1 })).toBe("i1");
  });
});

describe("a drop is named by the rows either side of it", () => {
  it("has nothing above at the top, nothing below at the bottom", () => {
    expect(between([1, 2, 3], 0)).toEqual({ above: null, below: 1 });
    expect(between([1, 2, 3], 1)).toEqual({ above: 1, below: 2 });
    expect(between([1, 2, 3], 3)).toEqual({ above: 3, below: null });
  });

  it("lands before the row below the line, else after the row above it", () => {
    expect(placeFor(1, 3, 4)).toEqual({ before: 4, after: 3 });
    expect(placeFor(5, null, 1)).toEqual({ before: 1, after: null });
    expect(placeFor(1, 5, null)).toEqual({ before: null, after: 5 });
  });

  it("does not move a row dropped just above or just below itself, or alone", () => {
    expect(placeFor(2, 1, 2)).toBeNull();
    expect(placeFor(2, 2, 3)).toBeNull();
    expect(placeFor(1, null, 1)).toBeNull();
    expect(placeFor(1, null, null)).toBeNull();
  });
});

describe("putting a list in order with rows hidden (D143)", () => {
  // A B C D, rows 1 2 3 4, with B on a drive that is out: A C D show.
  const shown = [1, 3, 4];

  it("names the showing rows either side, so the hidden row keeps its place", () => {
    // A dropped between C and D: before D, after C. Rust makes it B C A D.
    const { above, below } = between(shown, 2);
    expect(placeFor(1, above, below)).toEqual({ before: 4, after: 3 });
  });

  it("does not move a row dropped just above the next showing row", () => {
    // A dropped above C, its next showing row: where it already is.
    const { above, below } = between(shown, 1);
    expect(placeFor(1, above, below)).toBeNull();
  });
});

describe("ADD puts a folder in the list it was pressed on (D197)", () => {
  const storm: Drawn = { listId: 7, name: "Storm songs", items: [{ id: 1 }, { id: 2 }] };
  const other: Drawn = { listId: 9, name: "Dinner", items: [{ id: 3 }] };
  const library: Drawn = { listId: null, name: "", items: [{ id: 1 }, { id: 2 }, { id: 3 }] };

  it("names that list when the queue is another by the time the scan ends", () => {
    // ADD on Storm songs; a row of Dinner played while the folder scanned.
    expect(addPlan(storm, other, [2, 3, 4])).toEqual({ listId: 7, name: "Storm songs", put: [3, 4], already: 1 });
    // Or the queue went back to the library, which has no list to name.
    expect(addPlan(storm, library, [2, 3, 4])).toEqual({ listId: 7, name: "Storm songs", put: [3, 4], already: 1 });
  });

  it("leaves alone what the list holds as last drawn, while the window still shows it", () => {
    // Track 4 went in by hand while the folder scanned.
    const later: Drawn = { listId: 7, name: "Storm songs", items: [{ id: 1 }, { id: 2 }, { id: 4 }] };
    expect(addPlan(storm, later, [2, 3, 4])).toEqual({ listId: 7, name: "Storm songs", put: [3], already: 2 });
  });

  it("puts nothing in a list when the press was on the library or a smart playlist (#165)", () => {
    // Even if a hand list is the queue by the end: it is not the one pressed on.
    expect(addPlan(library, storm, [4])).toBeNull();
    expect(addPlan({ ...storm, smart: true }, storm, [4])).toBeNull();
  });
});
