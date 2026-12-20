# 智向 · SkillVector 后端

在 `server/` 运行 `cargo run --locked`，默认监听 `127.0.0.1:3000`。启动时自动创建 SQLite 数据库、执行迁移并生成本地 OIDC 签名密钥。配置见 `.env.example`，通过进程环境传入，不自动加载 `.env`。生产环境使用 HTTPS，并持久化数据库和签名密钥。

## 交互式控制台

在前台终端执行 `cargo run --locked`。启动成功后，控制台自动清屏，分上下两排显示 `SKILL` 和 `VECTOR`。字符画每行 37 个相同的 `#` 字形，使用 ANSI 默认前景色绘制笔画、灰色绘制背景，避免不同字符宽度造成错位。需要支持 ANSI 颜色的终端。在 `skillvector>` 后直接输入命令，HTTP 服务同时处理请求。

| 命令 | 操作 |
| --- | --- |
| `help` | 列出当前可用命令 |
| `status` | 显示业务 API 和管理后台的实际监听地址 |
| `admin-key show` | 在当前终端显示管理员密钥，请勿在共享或录制的终端执行 |
| `admin-key reset` | 在线生成新密钥，旧密钥立即失效；不会打印新密钥 |
| `exit` | 停止服务并退出，也可按 Ctrl+C |

管理后台关闭时，密钥命令不可用。空行按 Ctrl+D 仅关闭控制台，服务继续运行。标准输入或输出不是终端时不启动控制台。交互模式默认不打印常规请求日志，显式设置 `RUST_LOG=info` 可恢复。

## 管理员后台（仅内网）

管理页由 Rust 后端直接提供，不经过 Web 项目或业务端口。Unix 系统默认监听 `127.0.0.1:3001`。每次进程启动自动生成由大小写英文字母和数字组成的 64 字符随机管理密钥，不接受外部指定密钥；原 `ADMIN_TOKEN` 变量已移除，设置它不会生效。程序不将密钥写入文件、数据库、配置或服务日志。

除内置控制台外，也可以在另一终端以**同一操作系统账号**、相同工作目录操作运行中的服务。以下命令使用 `server/` 下的开发构建。

```sh
# 查看运行中服务的当前密钥
./target/debug/skillvector-server admin-key show

# 在线生成新密钥，不退出服务；命令只返回完成提示
./target/debug/skillvector-server admin-key reset
./target/debug/skillvector-server admin-key show
```

打开 `http://127.0.0.1:3001/admin`，输入本机 CLI 显示的密钥即可管理全部账号。管理页面只在内存中持有密钥，刷新、关闭页面或退出后需重新登录。重置命令返回成功后，旧密钥无法通过后续鉴权，管理页面下一次操作会要求重新登录；已通过鉴权的在途请求仍可能完成。进程退出后密钥消失，下次启动生成新的密钥。

独立 CLI 使用 Unix 域套接字，内置控制台直接操作同一份进程内密钥。两者都不通过 TCP 或 HTTP 查看或重置密钥。运行目录默认 `./data/admin-run`，服务与独立 CLI 可同时设置 `ADMIN_RUNTIME_DIR` 指向同一个绝对路径。目录必须归属于服务账号且无组或其他用户访问权限，自动创建时为 `0700`；套接字为 `0600`，服务和独立 CLI 均检查对端账号。目录内仅保留空锁文件和通信套接字，不保存密钥；每个实例须使用独立目录。服务未运行时独立 CLI 失败，不会启动新服务或生成替代密钥。

将 `ADMIN_BIND_ADDRESS` 设为空字符串可以关闭管理监听和 CLI 控制服务。默认控制机制支持 Linux、macOS 等 Unix 系统。其他系统默认不开启管理服务，显式启用会报错。不要将 CLI 输出重定向到文件或日志。服务账号、root 或调试器能够访问进程内存和本机控制服务，应按管理员权限保护；程序内存也受操作系统的交换区、核心转储策略影响。

内网多人使用时，优先保留回环监听，由**仅内网可达**的 HTTPS 反向代理转发管理端口。也可将 `ADMIN_BIND_ADDRESS` 设为独立的私网 IPv4 或 IPv6 ULA 地址，仅向受信代理开放端口。拒绝通配和公网地址。私网绑定不能防止公网代理或 NAT 转发；防火墙限制来源，公网网关只转发业务端口，禁止公开映射管理端口。不要通过明文网络传输令牌。

### 邮件激活与账号管理

1. 通过进程环境设置 `OIDC_ISSUER_URL` 为收件人可访问的**业务后端**源（如 `https://api.example.edu.cn`，不要带路径），反向代理须转发 `/api/v1/auth/activate` 和 `/api/v1/auth/activate.js`。不要暴露管理端口。
2. 设置 `SMTP_HOST`、`SMTP_FROM` 和 `SMTP_PORT`（默认 587，强制 STARTTLS；465 为隐式 TLS）。需要认证时同时设置 `SMTP_USERNAME`、`SMTP_PASSWORD`。本地可使用 `127.0.0.1:1025` 等回环地址的无认证测试收件器。修改环境变量后重启服务。未配置邮件服务仍可查询、删除和管理已有账号，但不能发送邀请。
3. 登录管理页，在「前端登录地址」保存实际 Web 登录地址（如 `https://career.example.edu.cn/`，本机可用 `http://127.0.0.1:5173/`）。该设置保存在 SQLite 中，激活时读取当前值，不必逐个填写。
4. 点击「创建账号」，选择教职工、招聘者或学生，只填姓名和校园邮箱。管理员创建的账号不绑定教职工，不要求学号。收件人在 24 小时内打开链接，设置密码并点击「确认激活」，再点击「前往登录」。链接只可用一次，仅打开页面不会激活。发送失败时已保存的账号仍为待激活，修正配置后可重发，旧链接立即失效。

可按姓名、邮箱、学号搜索或按身份筛选，包括教职工创建的账号。编辑身份会解除教职工关联，换邮箱须在新邮箱重新激活并设置密码；更换身份、邮箱或停用时撤销业务会话。删除账号会删除其会话、对话和发布的岗位，名下账号仅解除关联，不会被删除。

下列接口仅管理端口提供，逐次校验 `Authorization` 头内的 Bearer 管理密钥，不使用业务会话或 Cookie。

- `POST /admin/login`：验证令牌，成功返回 204，错误或缺失返回 401。
- `GET /admin/settings`、`PUT /admin/settings`：读取配置状态、保存 `{"frontend_url":"https://career.example.edu.cn/"}`。
- `GET /admin/accounts?q=关键词&role=student&page=1`：参数均可选，每页 20 条，返回 `accounts` 和 `more`。
- `POST /admin/accounts`：提交 `{"display_name":"姓名","email":"user@cjlu.edu.cn","role":"teacher"}`，身份为 `teacher`、`recruiter` 或 `student`，成功返回 201 和 `id`；邮箱已占用返回 409，不再返回初始密码。
- `PUT /admin/accounts/{id}`：提交同样三个字段，可另传 `disabled`；`POST /admin/accounts/{id}/resend` 重发邀请；`DELETE /admin/accounts/{id}` 永久删除。

## 业务鉴权

`/api/v1` 下登录和邮件激活页面、脚本及确认接口允许匿名访问。学生、招聘者和教职工都由上级管理者开户，不开放自助注册；其余业务路由统一校验 `Authorization: Bearer <access_token>`。健康探针和独立 OIDC 协议端点不走业务会话中间件，OIDC 令牌不能替代业务令牌。

学生、招聘者和教职工使用 `@cjlu.edu.cn` 邮箱；超级管理员可在内网后台创建全部三类账号。`POST /auth/activate` 接收邮件中的 `token` 和用户设置的 `password`，成功返回 `frontend_url`，不直接签发会话。未激活账号不能登录。已有账号的登录方式不变。教职工仍可在前端单独或 Excel 批量创建学生、创建招聘者。密码采用 Argon2id。邮箱密码登录后，客户端通过 `GET /me` 获取用户身份。服务端仅存令牌摘要，会话有效期 8 小时，`POST /auth/logout` 撤销当前会话。无有效会话返回 401，角色不符返回 403，非本人资源返回 404 或不出现在列表中。

| 业务路由 | 权限和行为 |
| --- | --- |
| `GET /teacher/students` | 教师仅能查看自己导入的学生，不含初始密码 |
| `POST /teacher/students/import` | 教师提交 `students` 数组，每行含 `row`、`display_name`、`student_no`、`email`；每批 1–100 人，邮箱全局唯一，学号在教师名下唯一，整批原子写入 |
| `POST /teacher/recruiters` | 教师开户招聘者，提交 `display_name`、`email`；初始密码仅当次返回，账号归属于创建教职工 |
| `PATCH /teacher/students/{id}` | 教师对名下学生提交 `{"disabled":true}` 停用并撤销所有业务会话；`false` 重新启用，不恢复旧会话 |
| `GET /jobs?page=1` | 师生查看所有岗位，招聘者仅查看本人发布的岗位，每页 5 条 |
| `POST /jobs` | 仅招聘者，必填 `company_name`、`title`、`location`、`description`、`contact` |
| `POST /assistant/conversations`、`POST /assistant/conversations/{id}/messages` | 仅师生，限本人会话 |

教职工在前端单独创建学生、Excel 批量导入和创建招聘者时，均只在成功响应中返回一次性随机 `initial_password`。这些账号首次登录仅返回 `must_change_password: true`，不签发令牌。以 `email`、初始 `password` 和不同的 `new_password` 登录后才发令牌。

## AI 对话

设置服务端环境变量 `AI_CHAT_URL`（完整的 OpenAI 兼容 Chat Completions 地址）、`AI_MODEL` 和 `AI_API_KEY`。未配置返回 503，不影响登录、账号管理和岗位发布。成功的问答保存在 SQLite 中，后续请求会携带本会话最近 8 轮问答发送至模型服务。不要把密钥放入前端构建变量。
