import { useEffect, useRef, useState } from 'react'

type CopySelection = { label: string; text: string; manual: boolean }

export function useCopyText() {
  const [selection, setSelection] = useState<CopySelection>()

  async function copy(label: string, text: string) {
    try {
      await navigator.clipboard.writeText(text)
      setSelection({ label, text, manual: false })
    } catch {
      setSelection({ label, text, manual: true })
    }
  }

  return { selection, copy, clear: () => setSelection(undefined) }
}

export function CopyFeedback({ selection }: { selection?: CopySelection }) {
  const manualCopy = useRef<HTMLTextAreaElement>(null)
  useEffect(() => {
    if (selection?.manual) {
      manualCopy.current?.focus()
      manualCopy.current?.select()
    }
  }, [selection])

  if (!selection) return null
  return selection.manual ? <>
    <p className="field-hint" role="status">剪贴板不可用，请手动复制已选中的{selection.label}。</p>
    <textarea className="source-copy-text" ref={manualCopy} readOnly rows={4} aria-label={selection.label + '文本'} value={selection.text} />
  </> : <p className="field-hint" role="status">已复制{selection.label}。</p>
}
