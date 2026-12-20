'use strict'

let token = location.hash.slice(1)
history.replaceState(null, '', location.pathname)
const form = document.querySelector('form')
const error = document.querySelector('[role=alert]')
const submit = document.querySelector('button')
if (token) form.hidden = false
else error.textContent = '请从邮件中的完整激活链接进入。'

form.onsubmit = async event => {
  event.preventDefault()
  if (submit.disabled) return
  const password = document.querySelector('#password').value
  if (password !== document.querySelector('#confirm').value) {
    error.textContent = '两次输入的密码不一致。'
    return
  }
  submit.disabled = true
  error.textContent = ''
  try {
    const response = await fetch(location.pathname, {
      method: 'POST', redirect: 'error',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ token, password }),
    })
    const data = await response.json()
    if (!response.ok) {
      error.textContent = data.error.message
      return
    }
    token = ''
    form.reset()
    form.hidden = true
    document.querySelector('#title').textContent = '账号已激活'
    document.querySelector('a').href = data.frontend_url
    document.querySelector('section').hidden = false
  } catch {
    error.textContent = '未收到有效响应，请检查网络后重试。'
  } finally {
    submit.disabled = false
  }
}
