import { describe, expect, it } from 'vitest'
import { renderSafeMarkdown } from '~/utils/markdownRenderer'
import { instanceUrlSchema } from '~/schemas/providerSchema'
import { customActionSchema } from '~/schemas/customActionSchema'
import { hasConflictMarkers } from '~/utils/conflict'
import { formatApplicationError } from '~/utils/tauriClient'

describe('Security hardening', () => {
  it('sanitizes XSS vectors in renderSafeMarkdown', () => {
    const vectors = [
      '<img/src=x/onerror=alert(1)>',
      '<svg onload=alert(1)>',
      '<a href="javascript:alert(1)">click</a>',
      '<a href="&#106;avascript:alert(1)">click2</a>',
      '<script>alert(1)</script>',
      '<iframe src="https://evil.com"></iframe>',
    ]

    for (const payload of vectors) {
      const rendered = renderSafeMarkdown(payload)
      const doc = new DOMParser().parseFromString(rendered, 'text/html')
      expect(doc.querySelectorAll('script, iframe, svg').length).toBe(0)
      for (const el of Array.from(doc.body.querySelectorAll('*'))) {
        for (const attr of Array.from(el.attributes)) {
          expect(attr.name.toLowerCase().startsWith('on')).toBe(false)
          expect(attr.value.toLowerCase()).not.toContain('javascript:')
        }
      }
    }

    const safe = renderSafeMarkdown('[GitHub](https://github.com) and `code`')
    expect(safe).toContain('href="https://github.com"')
    expect(safe).toContain('<code>code</code>')
  })

  it('requires https:// for provider instanceUrlSchema', () => {
    expect(instanceUrlSchema.safeParse('https://github.enterprise.com').success).toBe(true)
    expect(instanceUrlSchema.safeParse('http://github.enterprise.com').success).toBe(false)
  })

  it('rejects control characters in customActionSchema', () => {
    const result = customActionSchema.safeParse({
      action_identifier: 'test_action',
      display_name: 'Test',
      command_string: 'git status\u0000evil',
    })
    expect(result.success).toBe(false)
  })

  it('detects conflict markers with or without trailing whitespace', () => {
    const conflict = '<<<<<<<HEAD\nours\n=======\ntheirs\n>>>>>>>branch'
    expect(hasConflictMarkers(conflict)).toBe(true)
  })

  it('formats structured Rust ApplicationError payloads without [object Object] or raw JSON', () => {
    expect(
      formatApplicationError({
        type: 'GitExecutionFailed',
        message: { exit_code: 128, message: 'fatal: not a git repository' },
      })
    ).toBe('fatal: not a git repository')

    expect(
      formatApplicationError({
        type: 'GitExecutionFailed',
        message: { exit_code: 128, message: '' },
      })
    ).toBe('Git command failed with exit code 128.')

    expect(
      formatApplicationError({
        type: 'RateLimitExceeded',
        message: { retry_after_seconds: 42 },
      })
    ).toBe('Provider rate limit exceeded. Retry after 42 seconds.')

    expect(
      formatApplicationError({
        type: 'InvalidInput',
        message: 'Branch name cannot contain spaces',
      })
    ).toBe('Branch name cannot contain spaces')
  })
})
