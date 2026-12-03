import { useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { ScrollArea } from "@/components/ui/scroll-area"

const ROW_HEIGHT_REM = 1.75
const OVERSCAN_ROWS = 10

export function KnowledgeTreeList<Row extends { key: string }>({
  header,
  rows,
  renderRow,
}: {
  header: ReactNode
  rows: readonly Row[]
  renderRow: (row: Row) => ReactNode
}) {
  const viewportRef = useRef<HTMLDivElement>(null)
  const headerRef = useRef<HTMLDivElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const [range, setRange] = useState({ start: 0, end: 0 })
  const [focusedKey, setFocusedKey] = useState<string | null>(null)
  const rowCount = rows.length
  const focusedIndex = useMemo(() => (
    focusedKey === null ? -1 : rows.findIndex((row) => row.key === focusedKey)
  ), [rows, focusedKey])

  useLayoutEffect(() => {
    const viewport = viewportRef.current
    const list = listRef.current
    const header = headerRef.current
    if (!viewport || !list || !header) return

    let listTop = 0
    let viewportHeight = 0
    let rowHeight = 1
    let frame: number | null = null

    const updateRange = () => {
      const top = viewport.scrollTop - listTop
      const firstVisible = Math.floor(top / rowHeight)
      const endVisible = Math.ceil((top + viewportHeight) / rowHeight)
      const start = Math.max(0, Math.min(rowCount, firstVisible - OVERSCAN_ROWS))
      const end = Math.max(start, Math.min(rowCount, endVisible + OVERSCAN_ROWS))
      setRange((previous) => previous.start === start && previous.end === end ? previous : { start, end })
    }

    function scheduleUpdate() {
      if (frame !== null) return
      frame = requestAnimationFrame(() => {
        frame = null
        updateRange()
      })
    }

    const measure = () => {
      const rect = list.getBoundingClientRect()
      listTop = rect.top - viewport.getBoundingClientRect().top + viewport.scrollTop
      viewportHeight = viewport.clientHeight
      // The app scales rem units when its interface zoom changes.
      rowHeight = rowCount > 0 ? Math.max(1, rect.height / rowCount) : 1
      updateRange()
    }

    const resizeObserver = new ResizeObserver(measure)
    resizeObserver.observe(viewport)
    resizeObserver.observe(header)
    resizeObserver.observe(list)
    viewport.addEventListener("scroll", scheduleUpdate, { passive: true })
    measure()
    return () => {
      resizeObserver.disconnect()
      viewport.removeEventListener("scroll", scheduleUpdate)
      if (frame !== null) cancelAnimationFrame(frame)
    }
  }, [rowCount])

  const visibleRows = rows.slice(range.start, range.end).map((row, index) => ({
    row,
    index: range.start + index,
  }))

  // Keep keyboard focus on its row when the user scrolls it off screen.
  if (focusedIndex >= 0 && (focusedIndex < range.start || focusedIndex >= range.end)) {
    const focused = { row: rows[focusedIndex], index: focusedIndex }
    if (focusedIndex < range.start) visibleRows.unshift(focused)
    else visibleRows.push(focused)
  }

  return (
    <ScrollArea className="h-full" viewportRef={viewportRef}>
      <div className="p-2">
        <div ref={headerRef}>{header}</div>
        <div
          ref={listRef}
          className="relative [overflow-anchor:none]"
          style={{ height: `${rowCount * ROW_HEIGHT_REM}rem` }}
          onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) setFocusedKey(null)
          }}
        >
          {visibleRows.map(({ row, index }) => (
            <div
              key={row.key}
              className="absolute inset-x-0"
              style={{ top: `${index * ROW_HEIGHT_REM}rem`, height: `${ROW_HEIGHT_REM}rem` }}
              onFocus={() => setFocusedKey(row.key)}
            >
              {renderRow(row)}
            </div>
          ))}
        </div>
      </div>
    </ScrollArea>
  )
}
