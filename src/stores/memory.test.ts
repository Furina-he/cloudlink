import { describe, expect, it } from "vitest"

import type { MemoryEntry } from "@/bindings"
import { selectHasMemoryAttention } from "./memory"

function makeEntry(overrides: Partial<MemoryEntry> = {}): MemoryEntry {
  return {
    id: "mem_1",
    scope: "global",
    topic: "conventions",
    filePath: "global/conventions.md",
    assetIds: [],
    title: "变更前先确认回滚方案",
    content: "修改配置前保留上一版。",
    kind: "user-convention",
    status: "active",
    conflictIds: [],
    source: "user",
    writtenDate: "2026-12-17",
    revision: 1,
    createdAt: "2026-12-17T00:00:00Z",
    updatedAt: "2026-12-17T00:00:00Z",
    ...overrides,
  }
}

describe("memory store selectors", () => {
  it("flags attention only when conflicted memories exist", () => {
    expect(selectHasMemoryAttention([])).toBe(false)
    expect(selectHasMemoryAttention([makeEntry({ status: "active" }), makeEntry({ id: "mem_2", status: "possibly-stale" })])).toBe(false)
    expect(selectHasMemoryAttention([makeEntry({ status: "conflicted" })])).toBe(true)
  })
})
