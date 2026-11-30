import { marked } from 'marked'
import hljs from 'highlight.js'

/**
 * Configure marked renderer for code syntax highlighting.
 */
const customRenderer = new marked.Renderer()

customRenderer.code = function ({ text, lang }: { text: string; lang?: string }): string {
  const language = lang && hljs.getLanguage(lang) ? lang : undefined
  let highlighted = ''

  if (language) {
    try {
      highlighted = hljs.highlight(text, { language, ignoreIllegals: true }).value
    } catch {
      highlighted = escapeHtml(text)
    }
  } else {
    try {
      highlighted = hljs.highlightAuto(text).value
    } catch {
      highlighted = escapeHtml(text)
    }
  }

  const languageClass = language ? ` hljs language-${escapeHtml(language)}` : ' hljs'
  return `<pre><code class="${languageClass}">${highlighted}</code></pre>`
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

const ALLOWED_HTML_TAGS = new Set([
  'a',
  'b',
  'blockquote',
  'br',
  'code',
  'del',
  'details',
  'div',
  'em',
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'hr',
  'i',
  'img',
  'input',
  'li',
  'ol',
  'p',
  'pre',
  's',
  'span',
  'strong',
  'summary',
  'table',
  'tbody',
  'td',
  'th',
  'thead',
  'tr',
  'u',
  'ul',
])

const ALLOWED_SAFE_LINK_PROTOCOLS = new Set(['http:', 'https:', 'mailto:'])
const ALLOWED_SAFE_IMAGE_PROTOCOLS = new Set(['http:', 'https:'])

function isSafeUrl(rawUrl: string, allowedProtocols: Set<string>, allowRelativeHash: boolean): boolean {
  const trimmed = rawUrl.trim()
  if (!trimmed) return false
  if (allowRelativeHash && (trimmed.startsWith('#') || trimmed.startsWith('/'))) {
    return !trimmed.startsWith('//')
  }
  try {
    const parsed = new URL(trimmed)
    return allowedProtocols.has(parsed.protocol)
  } catch {
    return false
  }
}

function sanitizeDomNode(node: Node): void {
  const children = Array.from(node.childNodes)
  for (const child of children) {
    if (child.nodeType === 1) {
      const element = child as Element
      const tagName = element.tagName.toLowerCase()
      if (!ALLOWED_HTML_TAGS.has(tagName)) {
        element.remove()
        continue
      }

      const attributes = Array.from(element.attributes)
      for (const attribute of attributes) {
        const attrName = attribute.name.toLowerCase()
        if (attrName.startsWith('on') || attrName === 'style' || attrName === 'srcdoc') {
          element.removeAttribute(attribute.name)
          continue
        }

        if (tagName === 'a') {
          if (attrName === 'href') {
            if (!isSafeUrl(attribute.value, ALLOWED_SAFE_LINK_PROTOCOLS, true)) {
              element.setAttribute('href', '#')
            }
          } else if (attrName !== 'title' && attrName !== 'target' && attrName !== 'rel') {
            element.removeAttribute(attribute.name)
          }
        } else if (tagName === 'img') {
          if (attrName === 'src') {
            if (!isSafeUrl(attribute.value, ALLOWED_SAFE_IMAGE_PROTOCOLS, false)) {
              element.removeAttribute('src')
            }
          } else if (attrName !== 'alt' && attrName !== 'title') {
            element.removeAttribute(attribute.name)
          }
        } else if (tagName === 'input') {
          if (
            attrName === 'type' &&
            attribute.value.toLowerCase() !== 'checkbox'
          ) {
            element.remove()
            break
          }
          if (attrName !== 'type' && attrName !== 'checked' && attrName !== 'disabled') {
            element.removeAttribute(attribute.name)
          }
        } else if (attrName !== 'class' && attrName !== 'title' && attrName !== 'open') {
          element.removeAttribute(attribute.name)
        }
      }

      if (tagName === 'a') {
        element.setAttribute('rel', 'noopener noreferrer')
      }

      sanitizeDomNode(element)
    } else if (child.nodeType !== 3) {
      child.remove()
    }
  }
}

/**
 * Sanitizes parsed markdown HTML using a strict DOM tag/attribute/URL allowlist.
 */
function sanitizeHtmlWithAllowlist(html: string): string {
  if (typeof DOMParser === 'undefined') {
    return escapeHtml(html)
  }

  const parser = new DOMParser()
  const parsedDocument = parser.parseFromString(html, 'text/html')
  sanitizeDomNode(parsedDocument.body)
  return parsedDocument.body.innerHTML
}

/**
 * Parses markdown text into sanitized, safe HTML for display.
 */
export function renderSafeMarkdown(markdownContent: string | null | undefined): string {
  if (!markdownContent || !markdownContent.trim()) {
    return ''
  }

  try {
    const rawHtml = marked.parse(markdownContent, {
      gfm: true,
      breaks: true,
      async: false,
      renderer: customRenderer,
    }) as string

    return sanitizeHtmlWithAllowlist(rawHtml)
  } catch {
    return escapeHtml(markdownContent)
  }
}

