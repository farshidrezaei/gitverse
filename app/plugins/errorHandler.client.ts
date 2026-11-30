import { formatApplicationError } from '~/utils/tauriClient'

function resolveTranslatedErrorLabel(nuxtApp: ReturnType<typeof useNuxtApp>, key: string, fallback: string): string {
  try {
    const i18n = nuxtApp.$i18n as { t?: (k: string) => string } | undefined
    if (i18n?.t) {
      return i18n.t(key)
    }
  } catch {
    // Fallback if i18n is not ready
  }
  return fallback
}

export default defineNuxtPlugin((nuxtApp) => {
  // Capture unhandled Vue component render, watcher, and lifecycle errors
  nuxtApp.vueApp.config.errorHandler = (error, _instance, info) => {
    console.error('[GitVerse Vue Error]', info, error)
    try {
      const { notifyError } = useNotificationService()
      const title = resolveTranslatedErrorLabel(nuxtApp, 'errors.uiRenderFailed', 'Interface Rendering Error')
      const message = formatApplicationError(error)
      notifyError(title, message)
    } catch {
      // Prevent recursive failures if notification service is unmounted
    }
  }

  if (typeof window !== 'undefined') {
    // Prevent app crashes from unhandled asynchronous promise rejections
    window.addEventListener('unhandledrejection', (event) => {
      console.error('[GitVerse Unhandled Rejection]', event.reason)
      event.preventDefault()
      try {
        const { notifyError } = useNotificationService()
        const title = resolveTranslatedErrorLabel(nuxtApp, 'errors.asyncOperationFailed', 'Background Operation Failed')
        const message = formatApplicationError(event.reason)
        notifyError(title, message)
      } catch {
        // Prevent cascade
      }
    })

    // Capture uncaught window exceptions
    window.addEventListener('error', (event) => {
      console.error('[GitVerse Window Error]', event.error || event.message)
    })
  }
})
