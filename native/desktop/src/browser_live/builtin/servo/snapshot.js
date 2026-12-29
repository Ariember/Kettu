// Emit the subset of AXNode consumed by BrowserCdp.buildOutline. Keep handles
// off the DOM, so a replacement matching the same selector cannot inherit a ref.
function snapshot(origin, key, serial) {
  if (location.origin !== origin) return { failure: 'not_allowed' }
  const nodes = []
  const refs = new Map()
  const native = {
    a: 'link',
    article: 'article',
    aside: 'complementary',
    button: 'button',
    details: 'group',
    dialog: 'dialog',
    fieldset: 'group',
    footer: 'contentinfo',
    form: 'form',
    header: 'banner',
    hr: 'separator',
    iframe: 'iframe',
    img: 'image',
    label: 'labeltext',
    li: 'listitem',
    main: 'main',
    nav: 'navigation',
    ol: 'list',
    optgroup: 'group',
    option: 'option',
    p: 'paragraph',
    progress: 'progressbar',
    section: 'region',
    summary: 'button',
    table: 'table',
    tbody: 'rowgroup',
    td: 'cell',
    textarea: 'textbox',
    th: 'columnheader',
    thead: 'rowgroup',
    tr: 'row',
    ul: 'list',
    br: 'LineBreak',
  }
  const inputs = {
    button: 'button',
    checkbox: 'checkbox',
    color: 'button',
    file: 'button',
    image: 'button',
    number: 'spinbutton',
    radio: 'radio',
    range: 'slider',
    reset: 'button',
    search: 'searchbox',
    submit: 'button',
  }
  const fromContent = new Set([
    'button',
    'link',
    'heading',
    'option',
    'tab',
    'menuitem',
    'treeitem',
    'switch',
    'menuitemcheckbox',
    'menuitemradio',
    'checkbox',
    'radio',
    'labeltext',
  ])
  const skip = new Set(['head', 'script', 'style', 'template', 'noscript'])
  const roleOf = (el) => {
    const role = el.getAttribute('role')?.trim().split(/\s+/)[0].toLowerCase()
    if (role && /^[a-z]+$/.test(role) && role !== 'constructor') return role
    const tag = el.localName
    if (tag === 'input') return inputs[el.type] || 'textbox'
    if (tag === 'select') return el.multiple || el.size > 1 ? 'listbox' : 'combobox'
    if (/^h[1-6]$/.test(tag)) return 'heading'
    if (el.isContentEditable && !el.parentElement?.isContentEditable) return 'textbox'
    if (
      el.hasAttribute('onclick') ||
      (tag !== 'a' && el.tabIndex >= 0 && !Object.hasOwn(native, tag))
    )
      return 'button'
    if (tag === 'a' && !el.hasAttribute('href')) return 'generic'
    return Object.hasOwn(native, tag) ? native[tag] : 'generic'
  }
  const text = (el) => (el?.innerText || el?.textContent || '').slice(0, 1000).trim()
  const nameOf = (el, role) => {
    const ids = el.getAttribute('aria-labelledby')
    if (ids) {
      const name = ids
        .trim()
        .split(/\s+/)
        .slice(0, 32)
        .map((id) => text(el.getRootNode().getElementById(id)))
        .join(' ')
        .trim()
      if (name) return name
    }
    const label = el.getAttribute('aria-label')
    if (label) return label
    if (el.labels?.length) {
      const name = Array.from(el.labels, text).join(' ').trim()
      if (name) return name
    }
    if (el.localName === 'input') {
      if (el.type === 'image' && el.alt) return el.alt
      if (['submit', 'reset', 'button'].includes(el.type)) return el.value || el.type
      const wrapper = el.closest('label')
      if (wrapper) return text(wrapper)
    }
    if (el.localName === 'img') return el.alt || el.title
    if (role === 'option' && el.label) return el.label
    if (fromContent.has(role)) {
      const name = text(el) || el.querySelector('img[alt]')?.alt
      if (name) return name
    }
    return el.placeholder || el.title || ''
  }
  const properties = (el, role) => {
    const props = []
    const add = (name, value) => {
      const aria = el.getAttribute('aria-' + name)
      if (aria !== null)
        value = aria === 'true' ? true : aria === 'false' ? false : aria.slice(0, 80)
      if (value !== undefined && value !== false) props.push({ name, value: { value } })
    }
    add('disabled', el.disabled || el.matches(':disabled'))
    add('readonly', el.readOnly)
    add('checked', el.indeterminate ? 'mixed' : el.checked)
    add('selected', el.selected)
    add('multiselectable', el.multiple)
    add('expanded', el.localName === 'details' ? el.open : undefined)
    add(
      'level',
      role === 'heading' && /^h[1-6]$/.test(el.localName) ? Number(el.localName[1]) : undefined,
    )
    for (const name of ['pressed', 'invalid', 'haspopup', 'valuetext']) add(name)
    return props
  }

  let remaining = 512 * 1024
  let truncated = false
  const append = (parent, role, name) => {
    const node = { nodeId: String(nodes.length), role: { value: role }, childIds: [] }
    if (typeof name === 'string' && name) {
      const value = name.slice(0, 1000)
      remaining -= value.length
      node.name = { value }
    }
    if (parent) {
      node.parentId = parent.nodeId
      parent.childIds.push(node.nodeId)
    }
    nodes.push(node)
    return node
  }
  const visit = (el, parent, depth) => {
    if (depth > 64 || nodes.length >= 8190 || remaining <= 0) {
      truncated = true
      return
    }
    if (el.nodeType === 3) {
      if (el.nodeValue.trim()) append(parent, 'StaticText', el.nodeValue)
      else if (parent.childIds.length) append(parent, 'LineBreak')
      return
    }
    if (
      el.nodeType !== 1 ||
      skip.has(el.localName) ||
      el.hidden ||
      el.getAttribute('aria-hidden') === 'true' ||
      (el.localName === 'input' && el.type === 'hidden')
    )
      return
    const style = el.ownerDocument.defaultView.getComputedStyle(el)
    if (
      style.display === 'none' ||
      style.visibility === 'hidden' ||
      style.visibility === 'collapse'
    )
      return
    const role = roleOf(el)
    const node = append(parent, role, nameOf(el, role))
    const props = properties(el, role)
    if (props.length) node.properties = props
    if (
      el.type !== 'password' &&
      el.type !== 'file' &&
      ['textbox', 'searchbox', 'combobox', 'slider', 'spinbutton'].includes(role)
    ) {
      const value = el.isContentEditable ? text(el) : el.value
      if (typeof value === 'string' && value) node.value = { value: value.slice(0, 80) }
    }
    node.backendDOMNodeId = serial * 8192 + nodes.length
    refs.set(node.backendDOMNodeId, el)
    if (el.localName === 'iframe') {
      // contentDocument is null for cross-origin frames.
      const child = el.contentDocument
      if (child?.body) visit(child.body, node, depth + 1)
      return
    }
    if (el.localName === 'input' || el.localName === 'textarea') return
    const assigned = el.localName === 'slot' && el.assignedNodes?.({ flatten: true })
    const children = assigned?.length ? assigned : (el.shadowRoot || el).childNodes
    for (const child of children) {
      if (el.localName === 'details' && !el.open && child.localName !== 'summary') continue
      visit(child, node, depth + 1)
      if (nodes.length >= 8190 || remaining <= 0) {
        truncated = true
        break
      }
    }
  }
  const root = append(null, 'RootWebArea', document.title)
  visit(document.body || document.documentElement, root, 0)
  if (truncated) append(root, 'StaticText', 'Additional page content omitted.')
  Object.defineProperty(globalThis, key, { configurable: true, value: refs })
  return { nodes }
}
