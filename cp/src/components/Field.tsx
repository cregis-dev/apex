interface FieldProps {
  label: string
  hint?: string
  error?: string
  required?: boolean
  htmlFor?: string
  children: React.ReactNode
}

export default function Field({ label, hint, error, required, htmlFor, children }: FieldProps) {
  return (
    <div>
      <label
        htmlFor={htmlFor}
        style={{
          display: 'block', fontSize: 12, fontWeight: 500,
          color: 'var(--ink-2)', marginBottom: 6,
        }}
      >
        {label}
        {required && <span style={{ color: 'var(--brand)', marginLeft: 3 }}>*</span>}
      </label>
      {children}
      {error && (
        <div style={{ fontSize: 11.5, color: 'var(--err)', marginTop: 4 }}>{error}</div>
      )}
      {!error && hint && (
        <div style={{ fontSize: 11.5, color: 'var(--muted)', marginTop: 4 }}>{hint}</div>
      )}
    </div>
  )
}
