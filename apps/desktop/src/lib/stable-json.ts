// JSON for telling whether two documents are the same: the agent stores
// maps by key (`BTreeMap`) and gives them back in that order, while the
// app keeps the order in which keys were added (a key's overrides, a
// node's values). Objects are written with their keys sorted, so the order
// of keys never makes a difference; arrays keep theirs.

/** `value` as JSON, every object's keys sorted. */
export function stableJson(value: unknown): string {
  return JSON.stringify(value, (_key, item: unknown) => {
    if (item === null || typeof item !== "object" || Array.isArray(item)) return item
    const record = item as Record<string, unknown>
    return Object.fromEntries(
      Object.keys(record)
        .sort()
        .map((key) => [key, record[key]]),
    )
  })
}
