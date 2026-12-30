export function StatGridSkeleton({ count = 4 }: { count?: number }) {
  return (
    <div className="dash-grid-4" style={{ marginBottom: 16 }}>
      {Array.from({ length: count }).map((_, i) => (
        <div key={i} className="card" style={{ padding: '16px 18px', display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div className="skeleton" style={{ height: 12, width: 96 }} />
          <div className="skeleton" style={{ height: 26, width: 112 }} />
          <div className="skeleton" style={{ height: 12, width: 72 }} />
        </div>
      ))}
    </div>
  )
}

export function TableSkeleton({ rows = 6 }: { rows?: number }) {
  return (
    <div className="card" style={{ padding: 18, display: 'flex', flexDirection: 'column', gap: 12 }}>
      <div className="skeleton" style={{ height: 16, width: 160 }} />
      {Array.from({ length: rows }).map((_, i) => (
        <div key={i} className="skeleton" style={{ height: 34, width: '100%' }} />
      ))}
    </div>
  )
}

export function PageSkeleton() {
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      <StatGridSkeleton count={4} />
      <div className="card" style={{ padding: 18, display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div className="skeleton" style={{ height: 16, width: 180 }} />
        <div className="skeleton" style={{ height: 196, width: '100%' }} />
      </div>
      <TableSkeleton rows={5} />
    </div>
  )
}
