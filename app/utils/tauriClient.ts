import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

/**
 * Returns true when running inside a Tauri 2 native desktop WebView.
 */
export function isTauriRuntime(): boolean {
  if (typeof window === 'undefined') {
    return false
  }
  return '__TAURI_INTERNALS__' in window
}

/**
 * Invokes a typed Tauri backend command with consistent runtime checking.
 */
export async function invokeTauriCommand<TResult>(
  commandName: string,
  payload?: Record<string, unknown>,
): Promise<TResult> {
  if (!isTauriRuntime()) {
    throw new Error('TAURI_RUNTIME_UNAVAILABLE')
  }
  return invoke<TResult>(commandName, payload)
}

/**
 * Subscribes to a typed backend Tauri event and returns a safe cleanup callback.
 */
export async function subscribeTauriEvent<TPayload>(
  eventName: string,
  handler: (payload: TPayload) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {}
  }

  const unlisten = await listen<TPayload>(eventName, (event) => {
    handler(event.payload)
  })
  return unlisten
}

/**
 * Opens an external URL in the user's default web browser across desktop and web environments.
 */
export async function openExternalUrl(url: string): Promise<void> {
  let validatedUrl: string
  try {
    const parsed = new URL(url.trim())
    if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
      return
    }
    validatedUrl = parsed.toString()
  } catch {
    return
  }

  if (isTauriRuntime()) {
    try {
      await invokeTauriCommand('open_external_url', { url: validatedUrl })
      return
    } catch {
      // Fallback to window.open if IPC fails
    }
  }

  if (typeof window !== 'undefined') {
    window.open(validatedUrl, '_blank', 'noopener,noreferrer')
  }
}

/**
 * Reads plain text from system clipboard using native Tauri command or browser API.
 */
export async function readClipboardText(): Promise<string> {
  if (isTauriRuntime()) {
    try {
      const text = await invokeTauriCommand<string>('read_clipboard_text')
      if (text) return text
    } catch {
      // Fallback to browser navigator.clipboard
    }
  }

  if (typeof navigator !== 'undefined' && navigator.clipboard) {
    try {
      return await navigator.clipboard.readText()
    } catch {
      return ''
    }
  }

  return ''
}

/**
 * Unpacks any backend IPC or frontend runtime error into a clean, human-readable message.
 * Completely eliminates "[object Object]" toasts and raw JSON error payloads.
 */
export function formatApplicationError(error: unknown, fallbackMessage?: string): string {
  const defaultFallback = fallbackMessage || 'An unexpected error occurred'
  if (!error) {
    return defaultFallback
  }

  if (typeof error === 'string') {
    const trimmed = error.trim()
    return trimmed.length > 0 ? trimmed : defaultFallback
  }

  if (error instanceof Error) {
    return error.message.trim() || error.name || defaultFallback
  }

  if (typeof error === 'object') {
    const record = error as Record<string, unknown>

    if (record.type === 'RateLimitExceeded' && record.message && typeof record.message === 'object') {
      const rateLimit = record.message as Record<string, unknown>
      const seconds = typeof rateLimit.retry_after_seconds === 'number' ? rateLimit.retry_after_seconds : 60
      return `Provider rate limit exceeded. Retry after ${seconds} seconds.`
    }

    if (record.type === 'GitExecutionFailed' && record.message && typeof record.message === 'object') {
      const gitError = record.message as Record<string, unknown>
      const gitMessage = typeof gitError.message === 'string' ? gitError.message.trim() : ''
      const exitCode = typeof gitError.exit_code === 'number' ? gitError.exit_code : -1
      if (gitMessage.length > 0) {
        return gitMessage
      }
      return `Git command failed with exit code ${exitCode}.`
    }

    if (typeof record.message === 'string' && record.message.trim().length > 0) {
      return record.message.trim()
    }
    if (record.message && typeof record.message === 'object') {
      const nestedMessage = formatApplicationError(record.message, '')
      if (nestedMessage) return nestedMessage
    }
    if (typeof record.error === 'string' && record.error.trim().length > 0) {
      return record.error.trim()
    }
    if (record.error && typeof record.error === 'object') {
      const nestedError = formatApplicationError(record.error, '')
      if (nestedError) return nestedError
    }
    if (typeof record.standard_error === 'string' && record.standard_error.trim().length > 0) {
      return record.standard_error.trim()
    }
    if (typeof record.stderr === 'string' && record.stderr.trim().length > 0) {
      return record.stderr.trim()
    }
    if (typeof record.details === 'string' && record.details.trim().length > 0) {
      return record.details.trim()
    }
    if (typeof record.reason === 'string' && record.reason.trim().length > 0) {
      return record.reason.trim()
    }
    if (typeof record.type === 'string' && record.type.trim().length > 0 && !('message' in record)) {
      return record.type.trim()
    }
  }

  try {
    const serialized = JSON.stringify(error)
    if (serialized && serialized !== '{}') {
      return serialized
    }
  } catch {
    // Ignore stringify errors
  }

  return defaultFallback
}
