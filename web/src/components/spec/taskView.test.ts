import assert from "node:assert/strict";
import test from "node:test";
import { isLongDescription, taskDescription, taskStatus } from "./taskView.ts";

test("description comes from the server's field; the raw line only when there is none", () => {
  assert.equal(taskDescription({ text: "Сырая строка (Sonnet; REQ-X-1)", description: "Сырая строка" }), "Сырая строка");
  assert.equal(taskDescription({ text: "Сырая строка (Sonnet)", description: "" }), "Сырая строка (Sonnet)");
  assert.equal(taskDescription({ text: "Сырая строка (Sonnet)" }), "Сырая строка (Sonnet)");
});

test("status: the checklist wins, then the queue, never a guess", () => {
  assert.equal(taskStatus({ done: true }, [{ status: "in_progress" }]), "done");
  assert.equal(taskStatus({ done: false }, [{ status: "open" }, { status: "in_progress" }]), "in_progress");
  assert.equal(taskStatus({ done: false }, [{ status: "cancelled" }, { status: "cancelled" }]), "cancelled");
  assert.equal(taskStatus({ done: false }, [{ status: "cancelled" }, { status: "open" }]), "not_started");
  assert.equal(taskStatus({ done: false }, []), "not_started");
});

test("long descriptions are clamped by length or by lines", () => {
  assert.equal(isLongDescription("коротко"), false);
  assert.equal(isLongDescription("x".repeat(241)), true);
  assert.equal(isLongDescription("a\nb\nc\nd"), true);
});
