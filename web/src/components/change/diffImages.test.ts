import assert from "node:assert/strict";
import { test } from "node:test";
import { imageSides, isImagePath } from "./diffImages.ts";

test("an added image opens its new side only", () => {
  assert.deepEqual(imageSides({ kind: "added", path: "a.png" }, "old", "new"), [{ label: "Added", path: "a.png", ref: "new" }]);
});

test("a deleted image opens its old side at the path it had", () => {
  assert.deepEqual(imageSides({ kind: "deleted", path: "gone.png", from: "gone.png" }, "old", "new"), [{ label: "Deleted", path: "gone.png", ref: "old" }]);
});

test("a modified or renamed image shows before and after, not one picture", () => {
  assert.deepEqual(imageSides({ kind: "modified", path: "a.png" }, "old", "new"), [
    { label: "Before", path: "a.png", ref: "old" },
    { label: "After", path: "a.png", ref: "new" },
  ]);
  assert.deepEqual(imageSides({ kind: "renamed", path: "new.png", from: "old.png" }, "base", "head"), [
    { label: "Before", path: "old.png", ref: "base" },
    { label: "After", path: "new.png", ref: "head" },
  ]);
});

test("only previewable image extensions get a picture", () => {
  for (const path of ["a.png", "b.JPG", "c.webp", "d.svg", "e.avif"]) assert.equal(isImagePath(path), true, path);
  for (const path of ["a.txt", "b.zip", "c.pdf", "d.png.zip"]) assert.equal(isImagePath(path), false, path);
});
