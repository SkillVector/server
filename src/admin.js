'use strict'

const $ = selector => document.querySelector(selector)
const login = $('#login')
const workspace = $('#workspace')
const search = $('#search')
const settings = $('#settings form')
const editor = $('#editor')
const dialog = $('dialog')
const roles = { teacher: '教职工', recruiter: '招聘者', student: '学生' }
for (const [value, label] of Object.entries(roles)) {
  search.elements.role.add(new Option(label, value))
  editor.elements.role.add(new Option(label, value))
}
let credential = ''
let current = null
let page = 1
let filter = ''
let busy = false

function signOut() {
  credential = ''
  current = null
  dialog.close()
  for (const form of [login, editor, search, settings]) form.reset()
  $('tbody').replaceChildren()
  $('#destination').textContent = $('#message').textContent = $('#error').textContent = ''
  login.hidden = false
  workspace.hidden = $('#logout').hidden = true
}
$('#logout').onclick = signOut
window.addEventListener('pagehide', signOut)

async function request(path, method = 'GET', data) {
  const response = await fetch('/admin/' + path, {
    method, redirect: 'error',
    headers: { Authorization: `Bearer ${credential}`, 'Content-Type': 'application/json' },
    body: JSON.stringify(data),
  })
  if (response.status === 401) {
    signOut()
    throw new Error('管理令牌无效，请重新登录。')
  }
  if (response.status === 204) return
  const result = await response.json()
  if (!response.ok) {
    const error = new Error(result.error.message)
    error.code = result.error.code
    throw error
  }
  return result
}

async function run(action) {
  if (busy) return
  busy = true
  $('#message').textContent = $('#error').textContent = $('#editor [role=alert]').textContent = ''
  for (const node of [login, workspace, editor, $('#logout')]) node.inert = true
  try {
    await action()
  } catch (error) {
    const alert = dialog.open ? $('#editor [role=alert]') : $('#error')
    alert.textContent = error instanceof TypeError || error instanceof SyntaxError
      ? '未收到有效响应，请检查管理服务和网络。' : error.message
  } finally {
    if (!login.hidden) credential = ''
    for (const node of [login, workspace, editor, $('#logout')]) node.inert = false
    busy = false
  }
}

async function loadSettings() {
  const data = await request('settings')
  if (!credential) return
  settings.elements.frontend_url.value = data.frontend_url || ''
  $('#destination').textContent = data.frontend_url || '开户前请先填写'
  $('#settings').open = !data.frontend_url
  $('#mail-warning').hidden = data.smtp_configured
}

login.onsubmit = event => {
  event.preventDefault()
  run(async () => {
    credential = $('#token').value
    login.reset()
    await request('login', 'POST')
    if (!credential) return
    login.hidden = true
    workspace.hidden = $('#logout').hidden = false
    await loadSettings()
    await loadPage(1, '')
  })
}
settings.onsubmit = event => {
  event.preventDefault()
  run(async () => {
    await request('settings', 'PUT', Object.fromEntries(new FormData(settings)))
    await loadSettings()
    $('#message').textContent = '前端登录地址已保存。'
  })
}

function action(cell, label, handler) {
  const button = document.createElement('button')
  button.textContent = label
  button.onclick = handler
  cell.append(button)
  return button
}

function render(account) {
  const row = $('tbody').insertRow()
  const identity = row.insertCell()
  identity.textContent = account.display_name
  const email = document.createElement('small')
  email.textContent = account.email + (account.student_no ? ` · ${account.student_no}` : '')
  identity.append(email)
  row.insertCell().textContent = roles[account.role] || account.role
  const badge = document.createElement('span')
  badge.className = 'badge'
  if (account.disabled) {
    badge.classList.add('disabled')
    badge.textContent = '已停用'
  } else if (account.pending || account.must_change_password) {
    badge.classList.add('pending')
    badge.textContent = account.pending ? (account.expired ? '邀请已过期' : '待激活') : '待首次改密'
  } else badge.textContent = '已启用'
  row.insertCell().append(badge)
  row.insertCell().textContent = account.created_at.slice(0, 10)
  const actions = row.insertCell()
  const path = 'accounts/' + encodeURIComponent(account.id)
  if (account.pending && !account.disabled) action(actions, '重发邮件', () => run(async () => {
    await request(path + '/resend', 'POST')
    await loadPage(page)
    $('#message').textContent = `已向 ${account.email} 重发激活邮件，旧链接已失效。`
  }))
  action(actions, '编辑', () => editAccount(account))
  action(actions, '删除', () => {
    if (!confirm(`永久删除 ${account.display_name}（${account.email}）？\n该账号的会话、对话和发布的岗位也会删除。其名下账号会保留并解除关联。`)) return
    run(async () => {
      await request(path, 'DELETE')
      await loadPage(page)
      $('#message').textContent = `已删除 ${account.email}。`
    })
  }).className = 'danger'
}

async function loadPage(number, query = filter) {
  const result = await request(`accounts?page=${number}&${query}`)
  if (!credential) return
  if (number > 1 && !result.accounts.length) return loadPage(number - 1, query)
  filter = query
  page = number
  $('tbody').replaceChildren()
  result.accounts.forEach(render)
  $('#empty').hidden = result.accounts.length > 0
  $('#page').textContent = `第 ${page} 页`
  $('#prev').disabled = page === 1
  $('#next').disabled = !result.more
}

search.onsubmit = event => {
  event.preventDefault()
  const query = new URLSearchParams(new FormData(search))
  if (!query.get('role')) query.delete('role')
  run(() => loadPage(1, query.toString()))
}
search.elements.role.onchange = () => search.requestSubmit()
search.onreset = () => { if (credential && !busy) run(() => loadPage(1, '')) }
$('#prev').onclick = () => run(() => loadPage(page - 1))
$('#next').onclick = () => run(() => loadPage(page + 1))

function editAccount(account) {
  current = account
  editor.reset()
  $('#status-field').hidden = !current
  $('#disabled').checked = current?.disabled ?? false
  if (current) {
    for (const key of ['display_name', 'email', 'role']) editor.elements[key].value = current[key]
  }
  $('#editor-title').textContent = current ? '编辑账号' : '创建账号'
  $('#save').textContent = current ? '保存修改' : '创建并发送邮件'
  $('#hint').textContent = current
    ? '更换邮箱后须重新激活并设置密码。更换身份会解除教职工关联。以上操作会结束当前登录。'
    : '收件人须在 24 小时内确认邮箱并设置密码，才能登录。'
  $('#editor [role=alert]').textContent = ''
  dialog.showModal()
}
$('#create').onclick = () => editAccount(null)
$('#cancel').onclick = () => dialog.close()
dialog.oncancel = event => { if (busy) event.preventDefault() }
editor.onsubmit = event => {
  event.preventDefault()
  const data = Object.fromEntries(new FormData(editor))
  if (current) data.disabled = $('#disabled').checked
  run(async () => {
    try {
      if (current) await request('accounts/' + encodeURIComponent(current.id), 'PUT', data)
      else await request('accounts', 'POST', data)
    } catch (error) {
      if (credential && error.code === 'delivery_failed') {
        dialog.close()
        search.reset()
        await loadPage(1, '')
      }
      throw error
    }
    dialog.close()
    if (!current) search.reset()
    await loadPage(current ? page : 1, current ? filter : '')
    $('#message').textContent = !current || current.email !== data.email.trim().toLowerCase()
      ? `已向 ${data.email} 发送激活邮件。` : '账号已更新。'
  })
}
