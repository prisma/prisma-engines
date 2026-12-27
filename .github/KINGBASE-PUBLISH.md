# KES 原生引擎自动分发配置

源码仓库：[king-db/prisma-engines-kingbase](https://github.com/king-db/prisma-engines-kingbase/tree/7.10.0_kingbase)，版本分支：`7.10.0_kingbase`。
分发仓库：[king-db/prisma-engine-release](https://github.com/king-db/prisma-engine-release)，上传分支：`main`。

本流程构建原生 Schema Engine，支持 `debian-openssl-3.0.x`（Linux x64）和 `windows`（Windows x64）。Wasm npm 包按根目录 README 中的流程另行发布。

两个仓库的名称及触发分支已写在 `.github/workflows/build-engines-kingbase.yml` 中：`resolve` 任务限定源码仓库，`on.push.branches` 指定版本分支，`Checkout engine mirror` 步骤指定分发仓库及上传分支。维护者需要另外配置下面的 GitHub 权限和 Secret。

## 由维护者完成的一次性设置

1. 在源码仓库的 **Settings → Actions → General** 中启用 Actions，允许工作流引用 `actions/*` 和 `actions-rust-lang/setup-rust-toolchain`。工作流自身的 `GITHUB_TOKEN` 只申请源码读取权限。
2. 为分发仓库准备写入凭据。可以使用组织允许的 fine-grained personal access token：Resource owner 选择 `king-db`，Repository access 只选择 `prisma-engine-release`，Repository permissions 中授予 **Contents: Read and write**。令牌所属账号也必须拥有目标仓库的写入权限；如组织要求审批，先由组织批准。目标仓库的分支规则须允许该账号向 `main` 推送。
3. 在源码仓库的 **Settings → Secrets and variables → Actions → New repository secret** 添加 `ENGINES_BINARIES_TOKEN`，值为上一步的令牌。凭据只保存在 GitHub Secrets 中。源仓库自动生成的 `GITHUB_TOKEN` 不能代替另一个仓库的写入凭据。
4. 在分发仓库的 **Settings → Pages** 配置静态文件发布。使用分支发布时选择 **Deploy from a branch → main → /(root)**；已有可发布相同目录的 Pages 工作流时保留现有配置。确认以下下载根地址可用：

   ```text
   https://king-db.github.io/prisma-engine-release/
   ```

这些设置不会随 Fork 或 PR 自动迁移，需要目标仓库维护者配置。Secret 缺失时，主工作流会在编译前提示错误。

参考 GitHub 官方说明：[Actions Secret](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-secrets)、[工作流身份验证](https://docs.github.com/en/actions/tutorials/authenticate-with-github_token)、[GitHub Pages 发布来源](https://docs.github.com/en/pages/getting-started-with-github-pages/configuring-a-publishing-source-for-your-github-pages-site)。

## 触发方式

- 自动：代码合并或推送至 `7.10.0_kingbase`，且变更匹配工作流的 `paths`。仅修改 README 等文档不会触发构建。Fork 和外部 PR 不触发上传。
- 手动：在 **Actions → Build and publish Kingbase Schema Engines → Run workflow** 中选择工作流分支，`enginesRef` 填写要构建的源码提交号或分支，默认 `7.10.0_kingbase`。该入口只在工作流文件也存在于源码仓库默认分支时可用；仅在版本分支添加工作流不影响上述 push 触发方式。
- 单平台工作流也可以手动运行，只生成供下载的 Actions artifact，不会单独上传到分发仓库。

主流程先解析一个完整提交号，Linux 和 Windows 均检出该提交进行构建。两个平台全部成功，且版本信息、动态库依赖和校验和检查通过后，才执行上传。Linux 检查 OpenSSL 3 动态依赖；Windows 使用静态 CRT。构建时只清理 Schema Engine 入口的旧缓存，避免二进制携带上次构建的提交号。

## 分发结果

每个源码提交号使用独立目录：

```text
all_commits/<40位源码提交号>/debian-openssl-3.0.x/schema-engine.gz
all_commits/<40位源码提交号>/debian-openssl-3.0.x/schema-engine.gz.sha256
all_commits/<40位源码提交号>/debian-openssl-3.0.x/schema-engine.sha256
all_commits/<40位源码提交号>/windows/schema-engine.exe.gz
all_commits/<40位源码提交号>/windows/schema-engine.exe.gz.sha256
all_commits/<40位源码提交号>/windows/schema-engine.exe.sha256
```

工作流保留两个平台各自的 artifact，并在发布任务中保留合并后的 artifact。已有文件与本次产物不一致时拒绝覆盖；排查失败原因后以新源码提交重新构建，保留旧版本安装所依赖的文件。

上传完成后需等待 Pages 部署完成，并核对 gzip 包和两种校验文件均可下载。原生引擎发布成功后，由框架维护者更新框架固定的引擎提交号、验证安装和迁移，再发布框架 npm 包。
