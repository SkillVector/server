# 智向 · SkillVector 后端

在 `server/` 运行 `cargo run --locked`，默认监听 `127.0.0.1:3000`。启动时自动创建 SQLite 数据库、执行迁移并生成本地 OIDC 签名密钥。配置见 `.env.example`，通过进程环境传入，不自动加载 `.env`。生产环境使用 HTTPS，并持久化数据库和签名密钥。

## 数据库配置

在服务的工作目录中运行 `cargo run --locked -- db set`（已编译的程序用 `skillvector-server db set`）。依次输入类型、连接 URL 和对应凭据。URL、密码和令牌输入时不回显。`db status` 查看下次启动使用的类型和配置来源，`db reset` 清除本地配置，不删除数据库。前台控制台也接受这三条命令。

| 类型 | URL 示例 | 凭据 |
| --- | --- | --- |
| `sqlite` | `sqlite://skillvector.db` | 无 |
| `postgres` 或 `postgresql` | `postgresql://db.example.org:5432/skillvector` | 用户名、密码 |
| `mysql` | `mysql://db.example.org:3306/skillvector` | 用户名、密码 |
| `mariadb` | `mariadb://db.example.org:3306/skillvector` | 用户名、密码 |
| `libsql` 或 `turso` | `libsql://example.turso.io` | 认证令牌 |

数据库服务需事先建库并授予建表权限。MySQL 使用 8.0.16+，MariaDB 使用 10.6+。远程连接请配置 TLS 和证书校验。libSQL 也接受 HTTPS，只有本机 libSQL 可用 HTTP。独立输入的用户名和密码覆盖 URL 中的相应字段，密码中的 `@`、`/` 等字符原样输入。

配置以明文写入 `data/database.json`（Unix 权限 `0600`，已忽略），请限制工作目录访问权限。重启后生效，用 `/health/ready` 检查实际连接。启动会初始化表结构，切换数据库不会搬迁原有数据。

设置 `DATABASE_TYPE`、`DATABASE_URL`、`DATABASE_USERNAME`、`DATABASE_PASSWORD`、`DATABASE_AUTH_TOKEN` 中的任一项后，服务整组使用环境变量，不会混用文件里的凭据。只设置 URL 时按协议推断类型。无配置时使用本地 SQLite。开发模式始终使用内存 SQLite。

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
| `db set` / `db status` / `db reset` | 设置、查看或清除本地数据库配置 |
| `dev-password show` | 仅 Debug 开发服务可用，显示固定的开发者密码；请勿在共享或录制的终端执行 |
| `admin-key show` | 在当前终端显示管理员密钥，请勿在共享或录制的终端执行 |
| `admin-key reset` | 在线生成新密钥，旧密钥立即失效；不会打印新密钥 |
| `exit` | 停止服务并退出，也可按 Ctrl+C |

外部 CLI 也可通过 `cargo run --locked -- dev-password show` 在私有终端查看正在运行的开发实例密码；生产配置或 Release 构建没有该命令。管理后台关闭时，密钥命令不可用。空行按 Ctrl+D 仅关闭控制台，服务继续运行。标准输入或输出不是终端时不启动控制台。交互模式默认不打印常规请求日志，显式设置 `RUST_LOG=info` 可恢复。

### 连接运行中的服务

Unix 系统启用管理后台后，使用与服务相同的用户和 `ADMIN_RUNTIME_DIR`，在另一个私有终端运行 `cargo run --locked -- console` 或 `skillvector-server console`。未指定目录时，从服务的工作目录运行。客户端连接 `control.sock`，不会启动第二个后端。

`help` 列出命令。`status` 显示进程、运行时间、数据库就绪状态和监听地址。`stats` 显示各角色账号、岗位、能力词条和 AI 对话计数。`logs` 实时显示两个 HTTP 端口的请求方法、路由模板、状态码、响应头耗时和请求 ID，回车或 Ctrl+C 返回。`admin-key show` 和 `admin-key reset` 操作运行中实例的密钥。连接模式下 `exit`、Ctrl+D 或关闭终端仅断开控制台。

## 管理后台

业务服务启动时默认同时启动 `127.0.0.1:3001` 管理端口；设置 `ADMIN_BIND_ADDRESS` 为空可关闭。首次启动后在终端执行 `admin-key show` 查看当前进程的随机管理密钥，仅保存在内存中；服务重启后旧密钥失效。也可运行 `cargo run --locked -- admin-key show`。请勿将密钥放入前端环境变量、命令行参数、日志或浏览器。管理界面位于 `/admin`，登录页只为首次配置展示密钥输入框，登录后不再显示；关闭页面时立即清空浏览器内密钥。

管理后台可以创建教师账号、查看校园账号列表、修改身份与状态。学生账号仅由学生本人注册，招聘者账号由教师创建。管理操作和后台接口均需管理密钥鉴权。

## API

API 位于 `/api/v1`。认证会话采用 Bearer token。就业资讯支持公开浏览和提交岗位，学生技能档案及简历、AI 助手等功能按会话身份授权。
