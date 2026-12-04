// 测试夹具：Tauri 2.12.5（tauri/src/window/scripts/drag.js，MIT/Apache-2.0）的拖动脚本原样拷贝，仅把模板变量
// `__TEMPLATE_os_name__` 固定为 'macos'。用于回归测试“点哪里能拖”（OverlayDragHide.test.ts，F2）；
// 升级 Tauri 时对照上游同名文件更新。
;(function () {
  const TAURI_DRAG_REGION_ATTR = 'data-tauri-drag-region'
  const CLICKABLE_TAGS = new Set(['A', 'BUTTON', 'INPUT', 'SELECT', 'TEXTAREA', 'LABEL', 'SUMMARY'])
  const INTERACTIVE_ROLES = new Set(['button', 'link', 'menuitem', 'tab', 'checkbox', 'radio', 'switch', 'option'])

  function isClickableElement(el) {
    return (
      CLICKABLE_TAGS.has(el.tagName)
      || (el.hasAttribute('contenteditable') && el.getAttribute('contenteditable') !== 'false')
      || (el.hasAttribute('tabindex') && el.getAttribute('tabindex') !== '-1')
      || INTERACTIVE_ROLES.has(el.getAttribute('role'))
    )
  }

  function isDragRegion(composedPath) {
    for (const el of composedPath) {
      if (!(el instanceof HTMLElement)) continue
      const attr = el.getAttribute(TAURI_DRAG_REGION_ATTR)
      if (isClickableElement(el) && attr === null) return false
      if (attr === null) continue
      if (attr === 'false') return false
      if (attr === 'deep') return true
      if (attr === '' || attr === 'true') return el === composedPath[0]
    }
    return false
  }

  document.addEventListener('mousedown', (e) => {
    if (e.button === 0 && (e.detail === 1 || e.detail === 2) && isDragRegion(e.composedPath())) {
      if (e.detail === 2) return
      e.preventDefault()
      e.stopImmediatePropagation()
      window.__TAURI_INTERNALS__.invoke('plugin:window|start_dragging')
    }
  })
})()
