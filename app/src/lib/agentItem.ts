/**
 * The mark an item on a page carries, `data-agent-item={agentItemKey(kind, id)}`, by which the
 * assistant's highlight (`lib/agentHighlight`) and Shodh itself (`features/beside`) find it.
 * Pure: Node's tests load it.
 */

/** The `data-agent-item` value of item `id` of `kind` ("task", "memory", "setting", …). */
export function agentItemKey(kind: string, id: string): string {
  return `${kind}:${id}`;
}
