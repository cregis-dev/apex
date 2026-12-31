import { createContext, useCallback, useContext, useState } from 'react'

export type ToastKind = 'info' | 'ok' | 'warn' | 'err'

interface ToastItem {
  id: number
  msg: string
  kind: ToastKind
}

interface ToastCtx {
  push: (msg: string, kind?: ToastKind) => void
}

const Ctx = createContext<ToastCtx>({ push: () => {} })

let _id = 0

const TOAST_META: Record<ToastKind, { color: string; glyph: string }> = {
  ok: { color: 'var(--ok)', glyph: '✓' },
  err: { color: 'var(--err)', glyph: '!' },
  warn: { color: 'var(--warn)', glyph: '▲' },
  info: { color: 'var(--info)', glyph: 'i' },
}

export function ToastProvider({ children }: { children: React.ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([])

  const dismiss = useCallback((id: number) => {
    setToasts((t) => t.filter((x) => x.id !== id))
  }, [])

  const push = useCallback((msg: string, kind: ToastKind = 'info') => {
    const id = ++_id
    setToasts((t) => [...t, { id, msg, kind }])
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), 3400)
  }, [])

  return (
    <Ctx.Provider value={{ push }}>
      {children}
      <div
        aria-live="polite"
        style={{
          position: 'fixed', bottom: 20, right: 20,
          display: 'flex', flexDirection: 'column', gap: 8,
          zIndex: 1000, pointerEvents: 'none', maxWidth: 'min(380px, calc(100vw - 32px))',
        }}
      >
        {toasts.map((t) => {
          const meta = TOAST_META[t.kind]
          return (
            <div
              key={t.id}
              className="card"
              style={{
                borderLeft: `3px solid ${meta.color}`,
                padding: '10px 12px',
                fontSize: 13, fontWeight: 500,
                boxShadow: 'var(--shadow-lg)',
                animation: 'slide-in-row 180ms ease',
                pointerEvents: 'auto',
                display: 'flex', alignItems: 'center', gap: 9,
              }}
            >
              <span
                style={{
                  color: meta.color, fontWeight: 700, fontSize: 12,
                  width: 16, textAlign: 'center', flexShrink: 0,
                }}
              >
                {meta.glyph}
              </span>
              <span style={{ flex: 1, minWidth: 0, wordBreak: 'break-word' }}>{t.msg}</span>
              <button
                type="button"
                onClick={() => dismiss(t.id)}
                aria-label="Dismiss notification"
                style={{ color: 'var(--muted)', padding: '0 4px', fontSize: 14, lineHeight: 1 }}
              >
                ×
              </button>
            </div>
          )
        })}
      </div>
    </Ctx.Provider>
  )
}

export function useToast() {
  return useContext(Ctx)
}
