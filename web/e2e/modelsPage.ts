import type { Locator, Page } from "@playwright/test";

// The Models page lists catalog entities as selectable rows (and as nodes on its schema); the actions on an entity -- edit,
// switch, delete, verify, admit -- are in the panel of the selected one, not on its row.

/** The row (or schema node) of an entity, by text it shows: its name, slug or model id. */
export function entityRow(page: Page, text: string, exact = false): Locator {
  const rows = page.locator('li[data-testid^="row-"], button[data-testid^="schema-node-"]');
  return (exact ? rows.filter({ has: page.getByText(text, { exact: true }) }) : rows.filter({ hasText: text })).first();
}

/** Selects an entity and returns its panel. */
export async function openEntity(page: Page, text: string, exact = false): Promise<Locator> {
  await entityRow(page, text, exact).click();
  return page.getByTestId("catalog-panel");
}
