# 参与 Oinas 贡献

[English](./CONTRIBUTING.md)

## 本仓库的开发方式

所有开发、提交、合并请求和发版都使用 `main`，包括 Rust 和 GPUI。原迁移分支 `rust` 已停用，无需切换或重新创建。开发环境和检查命令见[源码运行说明](./CONTRIBUTING.md#run-from-source)和 [AGENTS.md](./AGENTS.md)。

`pnpm dev` 默认使用 `Oinas Dev` 数据目录，与安装版的 `Oinas` 目录分开。多个工作树可分别将 `KETTU_GPUI_DATA_DIR` 设为不同的绝对路径，数据会保存在该路径下的 `Oinas` 子目录中。

### 发布桌面版

1. 把验证过的提交推到 `main`，打开 [Actions → Release](https://github.com/Ariember/Oinas/actions/workflows/release.yml)，点击 **Run workflow**，选择 `main`。
2. 在 `version` 填入新版本号，例如 `1.2.3`。工作流只在构建目录中设置版本号，发布时为该提交打上 `v1.2.3` 标签。只想试打包时，留空版本号并保持 `publish` 未勾选，在运行记录里下载构建产物。
3. 按下表选择 `target`，默认是 `win32-x64`。选择 `all` 同时构建六个安装包，选择 `full-signed` 还会附带协议桥和已签名的插件清单。`channel` 选正式版 `stable` 或预发布版 `beta`，发布说明 `notes` 可留空。
4. 运行工作流。默认生成[发布草稿](https://github.com/Ariember/Oinas/releases)，核对安装包和 `sha256sums.txt` 后点击 **Publish release**。如需测试和上传成功后自动发布，在启动时勾选 `publish`。

| 桌面系统 | x64 目标     | ARM64 目标     | 安装包                   |
| -------- | ------------ | -------------- | ------------------------ |
| Windows  | `win32-x64`  | `win32-arm64`  | NSIS `.exe`              |
| macOS    | `darwin-x64` | `darwin-arm64` | 包含 Oinas.app 的 `.dmg` |
| Linux    | `linux-x64`  | `linux-arm64`  | amd64 或 arm64 的 `.deb` |

每个目标都在对应系统和架构的运行器上构建并检查安装包。可通过仓库变量 `MACOS_INTEL_RUNNER`（Intel）、`MACOS_RUNNER`（Apple 芯片）、`LINUX_RUNNER`（x64）或 `LINUX_ARM_RUNNER`（ARM64）指定运行器标签。自托管 Linux 运行器需要预装 [gpui-linux-deps.sh](./tools/workflow/gpui-linux-deps.sh) 列出的依赖。

上传前，Release 会等待本次构建对应的提交在推送到 `main` 时触发的 CI 通过。如果 CI 失败或被取消，请先解决问题并重新运行 CI，再重试发布。

草稿可以用同一组目标重新构建。标签已存在或草稿中有本次构建未包含的附件时，工作流会停止。修复已发布版本时请使用新版本号。

发布使用工作流内置的 GitHub 令牌。Windows 和 Linux 安装包未经签名，macOS 应用使用临时签名（ad-hoc），未经 Apple 公证。仅 `full-signed` 额外构建协议桥并生成签名的 `native-plugins-manifest.json`（要求配置与受信任公钥匹配的 `UPDATE_SIGNING_KEY`）。发布流程不包含守护进程安装包或 Docker 镜像。

## 向上游贡献

以下关于 Issue、`dev` 分支、审批和 CLA 的要求仅适用于向 [KettuAI/Kettu](https://github.com/KettuAI/Kettu) 贡献。

从 v0.2 起，Kettu 正式欢迎社区提交 Pull Request、Bug 反馈与功能建议。**所有 Pull Request 均须经过维护者（`@Amigoer`）Code Review 批准且通过检查后才能合并。**

- **Bug 反馈与功能建议**：欢迎通过 [Issue 表单](https://github.com/KettuAI/Kettu/issues/new/choose)用任意语言提交，附带截图更佳。
- **安全漏洞**：请遵循 [SECURITY.md](./SECURITY.md) 私下上报，切勿在公开 Issue 或 PR 中披露。
- **社区行为准则**：请遵守 [KettuAI 行为准则](https://github.com/KettuAI/.github/blob/main/CODE_OF_CONDUCT.md)。

### 哪些 PR 受欢迎

- **Bug 修复、跨平台兼容修复（Windows / Linux / macOS）与文档改进**：欢迎直接提 PR（如有对应 Issue 请关联）。
- **新功能、UI 交互改动、架构调整或引入新依赖**：**请先在 Issue 中讨论确认**（或认领带 `good first issue` / `help wanted` 标签的 Issue），得到维护者认可后再动手编码。未经讨论的大体量功能 PR 或顺带大面积重构可能会被礼貌关闭。

### Pull Request 提交流程

1. Fork KettuAI/Kettu，并从上游 **`dev`** 分支切出特性或修复分支。
2. 保持改动聚焦于单个问题，并遵守 [AGENTS.md](./AGENTS.md) 中的架构、UI 技术栈与安全红线。
3. 提 PR 前在本地运行检查：

   ```bash
   pnpm format:check
   pnpm lint
   pnpm typecheck
   pnpm test
   ```

   涉及界面改动时，请同时检查浅色与深色主题，并在 PR 描述中附上对比截图。

4. 将 Pull Request 的目标分支设为 **`dev`**（不要向 `main` 提 PR；`main` 仅用于 `dev → main` 正式发版晋升）。PR 标题请遵循英文 Conventional Commits 1.0.0（例如 `fix(sidebar): keep pinned group collapsed on restart`），因为仓库采用 Squash Merge，PR 标题会直接成为合并后的 commit 信息。
5. **签署 CLA**：首次提交 PR 时，机器人会在 PR 下贴出 [KettuAI 贡献者许可协议（CLA）](https://github.com/KettuAI/.github/blob/main/CLA.md) 链接。阅读后按评论指引回复那句英文确认语即可完成电子签署（同一仓库只需签一次）。
6. **维护者审核合并**：外部 Fork 的 CI 需维护者批准后运行；所有 PR 均须通过 `CI`、`CLA`、`PR Guard` 并获得 `@Amigoer` 的 Approve 后才会以 Squash Merge 合入 `dev`。审批后若再次推送新提交，旧的 Approve 会自动失效并重新审核。

### PR 评审硬性要求（社区 PR 必填）

所有社区及外部 PR 在合并到 `dev` 或 `main` 之前，均须经过维护者（`@Amigoer`）评审同意。为方便直接按端到端效果高效评审，提交 PR 时必须满足以下两点：

1. **涉及 UI 改动：必须附上修改前后的对比截图（或短录屏）**（如适用，需包含浅色与深色主题）。未提供前后对比视觉材料的 UI PR 无法进行评审。
2. **涉及逻辑或行为改动：必须写清楚具体是怎么做的**——说明问题根因或需求背景、**核心实现思路**、影响范围以及**端到端实际验证结果**。

### AI 辅助开发规范

我们欢迎你使用 Kettu 或任意编程助手辅助开发，但必须遵守以下底线：

- 提交前必须亲自阅读、理解并在本地验证 diff 中的每一行改动。
- 忽视仓库规范、未经实测的批量生成式低质 PR 会被直接关闭。
- Commit 信息、PR 描述和代码注释保持简洁客观，不附带工具自动生成的署名尾巴。

### 许可证、依赖与商标边界

- **开源协议与 CLA**：本仓库代码采用 [AGPL-3.0](./LICENSE) 许可（含 [LICENSE-EXCEPTION](./LICENSE-EXCEPTION) 中的 affectUI 附加许可；`packages/plugin-api` 采用 [MIT](./packages/plugin-api/LICENSE)）。签署 [KettuAI CLA](https://github.com/KettuAI/.github/blob/main/CLA.md) 后，你仍保留自己代码的著作权，同时向项目方授予开源及商业再授权所需的许可。
- **第三方依赖与代码复用**：未经维护者在 Issue 中提前同意，禁止新增第三方依赖；新依赖与复用代码仅限 MIT / Apache-2.0 / BSD / ISC 等宽松商业友好协议，严禁搬运外部 GPL/AGPL 或无许可证代码。
- **商标声明**：Kettu 名称、Logo 及官方品牌资产归 KettuAI 所有，修改后的衍生分发不得冒用官方名义。

## 本地开发、PR 检查与 UI 技术栈

本仓库中的 Pull Request 均以 `main` 为目标分支，须遵守 [AGENTS.md](./AGENTS.md#conventions) 中的规范并通过 CI 与本地检查（`pnpm format:check`、`pnpm lint`、`pnpm typecheck`、`pnpm test`；上游 `dev` 分支与 CLA 要求仅适用于 `KettuAI/Kettu`）。完整开发环境搭建（Rust、Node.js 22.13+、pnpm 10、`pnpm dev`、GPUI 测试场景、Daemon）及 UI 技术栈细则，请直接查阅英文版 [CONTRIBUTING.md](./CONTRIBUTING.md#run-from-source) 与 [AGENTS.md](./AGENTS.md)。
