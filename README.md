# 智向 · SkillVector 后端

在 `server/` 运行 `cargo run --locked`，默认监听 `127.0.0.1:3000`。启动时自动创建 SQLite 数据库、执行迁移并生成本地 OIDC 签名密钥。配置见 `.env.example`，通过进程环境传入，不自动加载 `.env`。生产环境使用 HTTPS，并持久化数据库和签名密钥。

## 本机开发环境

在 `server/` 下启动，无需每次设置密码：

```zsh
APP_ENV=development cargo run --locked
```

首次启动自动生成本机固定密码，保存在 `data/dev-account-password`（已忽略，不提交 Git）。同一个密码供以下三个角色账号使用：

| 身份 | 邮箱 |
| --- | --- |
| 学生 | `dev-student@cjlu.edu.cn` |
| 教师 | `dev-teacher@cjlu.edu.cn` |
| 招聘者 | `dev-recruiter@cjlu.edu.cn` |

开发服务启动后，在其交互式 CLI 输入 `dev-password show` 查看密码；也可在另一私有终端运行 `cargo run --locked -- dev-password show`。该指令仅存在于 Debug 构建，须有正在运行的开发服务，且只向私有终端输出密码。重启后密码不变。若显式设置 `DEV_ACCOUNT_PASSWORD`，则优先使用环境变量。
开发模式下，助手回复使用固定测试文本，并等待约 4 秒后返回，确保前端思考动画至少完整播放一轮。此等待只用于开发模式。

管理员账号 `dev@cjlu.edu.cn` 仍保留，拥有全部业务权限并可管理开发库的所有学生。三个角色账号用于各身份界面的权限与流程调试。所有账号都只在开发模式创建，生产数据库不会创建这些账号。

开发模式只允许回环监听，勿通过代理或前端开发服务器对外开放。忽略 `DATABASE_URL` 和 `OIDC_PRIVATE_KEY_PATH`，使用内存 SQLite 和独立签名密钥 `data/oidc-development.pem`。服务退出后所有开发数据和会话丢弃。默认或 `APP_ENV=production` 不创建开发账号；标准 Release 构建拒绝以 `development` 启动。

## 交互式控制台

在前台终端执行 `cargo run --locked`。启动成功后，控制台自动清屏，分上下两排显示 `SKILL` 和 `VECTOR`。字符画每行 37 个相同的 `#` 字形，使用 ANSI 默认前景色绘制笔画、灰色绘制背景，避免不同字符宽度造成错位。需要支持 ANSI 颜色的终端。在 `skillvector>` 后直接输入命令，HTTP 服务同时处理请求。

| 命令 | 操作 |
| --- | --- |
| `help` | 列出当前可用命令 |
| `dev-password show` | 仅 Debug 开发服务可用，显示固定的开发者密码；请勿在共享或录制的终端执行 |
| `admin-key show` | 在当前终端显示管理员密钥，请勿在共享或录制的终端执行 |
| `admin-key reset` | 在线生成新密钥，旧密钥立即失效；不会打印新密钥 |
| `exit` | 停止服务并退出，也可按 Ctrl+C |

外部 CLI 也可通过 `cargo run --locked -- dev-password show` 在私有终端查看正在运行的开发实例密码；生产配置或 Release 构建没有该命令。管理后台关闭时，密钥命令不可用。空行按 Ctrl+D 仅关闭控制台，服务继续运行。标准输入或输出不是终端时不启动控制台。交互模式默认不打印常规请求日志，显式设置 `RUST_LOG=info` 可恢复。

## 管理后台

业务服务启动时默认同时启动 `127.0.0.1:3001` 管理端口；设置 `ADMIN_BIND_ADDRESS` 为空可关闭。首次启动后在终端执行 `admin-key show` 查看当前进程的随机管理密钥，仅保存在内存中；服务重启后旧密钥失效。也可运行 `cargo run --locked -- admin-key show`。请勿将密钥放入前端环境变量、命令行参数、日志或浏览器。管理界面位于 `/admin`，登录页只为首次配置展示密钥输入框，登录后不再显示；关闭页面时立即清空浏览器内密钥。

管理后台可以创建教师账号、查看校园账号列表、修改身份与状态。学生账号仅由学生本人注册，招聘者账号由教师创建。管理操作和后台接口均需管理密钥鉴权。

## API

模拟面试提供 `/interviews` 列表与创建、`/interviews/{id}` 详情、`/interviews/{id}/messages` 回答(SSE 流式返回面试官提问,第 5 个回答后生成反馈并结束面试);开发环境自带测试岗位并为 `dev-student` 预置能力词条。

API 位于 `/api/v1`。认证会话采用 Bearer token。就业资讯支持公开浏览和提交岗位，学生技能档案及简历、AI 助手等功能按会话身份授权。
