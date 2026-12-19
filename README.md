# Prisma Engines

## KingbaseES（KB）适配

本仓库是 Prisma Engines 的金仓 KingbaseES 社区适配版本，提供 `kingbase-mysql` 和 `kingbase-oracle` 两个 provider。配套 CLI、Client 和 JavaScript 驱动适配器位于 [prisma-v7 的 kingbase 分支](https://github.com/lifeng5210/prisma-v7/tree/kingbase)，应用安装与使用方式见该仓库根 README。

| 数据库模式      | Prisma provider   | 适配验证环境    |
| --------------- | ----------------- | --------------- |
| MySQL 兼容模式  | `kingbase-mysql`  | R3 V009R003C018 |
| Oracle 兼容模式 | `kingbase-oracle` | R2 V009R002C016 |

### 适配范围

- PSL：两个 provider 的模型校验、原生类型和连接器能力声明。
- SQL 构建与渲染：查询 AST、数据库方言、参数和类型处理。
- Query Compiler：编译 Prisma 查询，输出由 TypeScript 查询解释器通过驱动适配器执行的查询计划。
- 原生 Schema Engine：金仓表结构内省、迁移 SQL 生成与执行。

Prisma 7 的数据库 URL 在 `prisma.config.ts` 中配置，PSL datasource 中只指定 provider 等模型配置。原生 Schema Engine 通过 CLI 的 `--datasource` JSON 参数接收连接信息，字段为 `url` 和可选的 `shadowDatabaseUrl`。

### 构建与发布概览

本仓库对外发布一个 npm 包 `@prisma-kb/engine-bundle`，包含 Schema Wasm 和 Query Compiler Wasm。源码目录和内部模块名保留。原生 Schema Engine 继续按平台构建并上传原有镜像。

| 产物 | 包内入口或分发方式 |
| --- | --- |
| Schema 解析、校验和格式化 | `@prisma-kb/engine-bundle/prisma-schema-wasm` |
| 查询计划编译 | `@prisma-kb/engine-bundle/query-compiler-wasm/<provider>/` |
| 原生 Schema Engine | 原有 GitHub Actions 构建及引擎镜像 |

Schema 模块保持 CommonJS，查询编译器保持 ESM。每个 provider 均包含 fast 和 small 两套 JS、类型声明及 Wasm。加载时应使用同一套构建文件。

npm 包在 `prisma.enginesVersion` 中记录源码提交号。框架使用此包时，应同步核对原生引擎修订。旧版两个 Wasm 包的 npm 历史版本继续保留。

### 自动构建和发布原生引擎

总入口为 [build-engines-kingbase.yml](.github/workflows/build-engines-kingbase.yml)，在 Actions 页面显示为 **Build and publish Kingbase Schema Engines**。它会用同一个提交并行构建以下两个平台，全部成功后汇总、校验并上传产物。

| 平台 | 子工作流 | 镜像目录名 |
| --- | --- | --- |
| Linux x64、glibc、OpenSSL 3 | [build-engines-linux-kingbase.yml](.github/workflows/build-engines-linux-kingbase.yml) | `debian-openssl-3.0.x` |
| Windows x64 | [build-engines-windows-kingbase.yml](.github/workflows/build-engines-windows-kingbase.yml) | `windows` |

#### 首次配置

1. 为镜像仓库 `lifeng5210/prisma-engines-binaries` 创建 fine-grained personal access token，只选择该仓库，授予 **Contents: Read and write** 权限。
2. 在源码仓库 `lifeng5210/prisma-engines` 的 **Settings → Secrets and variables → Actions → New repository secret** 中添加 `ENGINES_BINARIES_TOKEN`，值为上一步生成的令牌。
3. 在镜像仓库的 **Settings → Pages** 中，将发布源设为 **Deploy from a branch → main → /(root)**。
4. 将总工作流、两个子工作流和 [发布脚本](.github/workflows/utils/publishKingbaseArtifacts.sh) 提交并推送到源码仓库的 `kingbase` 分支。

令牌授权的目标是镜像仓库，Secret 保存的位置是源码仓库。源码仓库默认的 `GITHUB_TOKEN` 无法代替此跨仓库凭据。

#### 日常发布

1. 将需要发布的 Rust 源码、Cargo 配置或 KB 构建配置提交并推送到 `kingbase` 分支。工作流构建本次推送的提交；仅修改 README 不会触发构建，具体触发路径见总工作流的 `on.push.paths`。
2. 打开源码仓库的 [Actions 页面](https://github.com/lifeng5210/prisma-engines/actions)，查看 **Build and publish Kingbase Schema Engines**。`build-linux`、`build-windows` 均成功后，`publish` 才会汇总并上传两份产物。
3. 在 `publish` 任务的 Summary 中取得本次引擎的完整提交号和镜像链接。产物自动提交到 [prisma-engines-binaries](https://github.com/lifeng5210/prisma-engines-binaries) 的 `main` 分支，无需手工下载后再上传。
4. 等待镜像仓库的 Pages 部署成功，再确认两个平台的压缩包和校验文件都能从镜像站下载。完成后，继续下面的 npm 包发布步骤。

每次发布会在镜像仓库新增以下目录；原始二进制不单独上传，`.sha256` 文件用于校验压缩包和解压后的内容：

```text
all_commits/<引擎完整提交号>/
├── debian-openssl-3.0.x/
│   ├── schema-engine.gz
│   ├── schema-engine.gz.sha256
│   └── schema-engine.sha256
└── windows/
    ├── schema-engine.exe.gz
    ├── schema-engine.exe.gz.sha256
    └── schema-engine.exe.sha256
```

下载地址为 `https://lifeng5210.github.io/prisma-engines-binaries/all_commits/<引擎完整提交号>/<平台>/<文件名>`。旧提交的产物保留；再次发布相同文件不会创建新提交，同一提交下的文件内容发生变化时会拒绝覆盖。

如需手动指定源码，可在总工作流的 **Run workflow** 中填写 `enginesRef`（完整提交号或分支名）。GitHub 要求手动入口存在于默认分支；使用此方式前，需在默认分支提供总工作流及两个子工作流。单独运行平台子工作流只生成 Actions 下载产物。

当前自动流程生成压缩包和 SHA-256 校验文件，不生成 GPG 签名，也不发布 npm 包。

### 本地构建

本地调试原生引擎或打包 Wasm 时，先获取源码：

```sh
git clone --branch kingbase https://github.com/lifeng5210/prisma-engines.git
cd prisma-engines
```

使用 `rust-toolchain.toml` 固定的 Rust 工具链。原生构建需要对应平台的编译工具；Linux 还需要 OpenSSL 开发库和 `pkg-config`，Windows 使用 MSVC 工具链。

```sh
cargo build --release --locked -p schema-engine-cli
```

该命令只构建本机平台的原生引擎。Linux/macOS 产物为 `target/release/schema-engine`，Windows 产物为 `target/release/schema-engine.exe`。需要自动构建并发布两平台产物时，使用上面的总工作流。

#### Wasm 打包

以下为 Bash 命令，需安装 `make`、`jq`，以及与 `Cargo.lock` 中 `wasm-bindgen` 版本匹配的 `wasm-bindgen-cli`。Query Compiler 的 release 构建还需要 Binaryen 的 `wasm-opt` 和 GNU coreutils 的 `numfmt`，确保这些命令在 `PATH` 中可用。发布脚本会检查 `wasm-opt` 是否支持所需优化参数。Linux x86_64 上如果系统版本过旧，会从 Binaryen 官方下载与 CI 一致的 124 版到 `target/tools` 缓存。可通过 `WASM_OPT=/绝对路径/wasm-opt` 指定已有工具，其他平台需自行安装支持这些参数的版本。

在仓库根目录运行以下命令，统一版本通过 `ENGINE_BUNDLE_VERSION` 指定，默认使用 `7.10.0-kb.7`。

```sh
ENGINE_BUNDLE_VERSION=7.10.0-kb.7 make pack-engine-bundle
ENGINE_BUNDLE_VERSION=7.10.0-kb.7 make verify-engine-bundle
```

打包会重新构建 Schema Wasm、全部七个 provider 的 fast/small Query Compiler，然后检查模型解析和真实查询计划编译。产物位于 `target/engine-bundle/prisma-kb-engine-bundle-<版本>.tgz`。

默认采用 release 构建。开发验证可设置 `WASM_BUILD_PROFILE=dev`，包内会记录实际构建配置。正式分发使用 release。

```sh
# 构建、验证并模拟发布
ENGINE_BUNDLE_VERSION=7.10.0-kb.7 make publish-engine-bundle-dryrun

# 构建、验证并发布到 latest
ENGINE_BUNDLE_VERSION=7.10.0-kb.7 NPM_DIST_TAG=latest make publish-engine-bundle
```

GitHub Actions 的 `Publish Kingbase engine bundle` 工作流手动触发，默认模拟发布，只发布统一包。原来的两个独立 Wasm 发布工作流已移除。

`schema-engine/schema-engine-wasm` 是另一个上游模块，其构建脚本启用 SQLite 和 PostgreSQL。KB 的迁移与内省使用原生 Schema Engine。

### 配套 npm 包发布顺序

1. 在目标提交构建原生引擎并确认原有镜像可下载。
2. 构建、验证并发布统一 `@prisma-kb/engine-bundle`。
3. 框架仓库将构建依赖切换到此版本，Schema 和 Query Compiler 的路径分别使用上述两个子入口，并核对原生引擎与 Wasm 的修订记录。
4. 构建并回归验证统一 `prisma-kb` 框架包，再发布该包。

应用安装统一框架包，Wasm 包是框架构建依赖。

框架中旧的 `@prisma-kb/prisma-schema-wasm/src/...` 路径迁移到 `@prisma-kb/engine-bundle/prisma-schema-wasm/src/...`，旧的 `@prisma-kb/query-compiler-wasm/<provider>/...` 路径迁移到 `@prisma-kb/engine-bundle/query-compiler-wasm/<provider>/...`。这是同一个 npm 包的两个子入口。

框架已将 Wasm 构建依赖和加载路径切换为统一包。发布顺序为先发布统一引擎包，再在框架仓库执行 `pnpm install --no-frozen-lockfile` 更新 npm 锁定信息并发布框架包。

### 兼容性与分发

全文检索接受金仓原生 `tsquery` 表达式，不转换 MySQL Boolean Mode 输入。MySQL 兼容模式使用 `simple` 配置并支持 Prisma 管理的 `@@fulltext` 索引；Oracle 兼容模式使用数据库默认配置，不提供 `@@fulltext`。类型转换、聚合和溢出行为遵循数据库原生规则。

KB 发行版的原生引擎由主仓库的 `@prisma-kb/engines` 按 `@prisma-kb/engines-version` 指定的修订下载，默认镜像为 <https://lifeng5210.github.io/prisma-engines-binaries>。Schema 工具和 Query Compiler 通过统一的 `@prisma-kb/engine-bundle` 分发。

下方保留上游 Prisma Engines 文档；KB 分支的 provider、包名、构建和使用方式以本节为准。

---

[![Schema Engine + sql_schema_describer](https://github.com/prisma/prisma-engines/actions/workflows/test-schema-engine.yml/badge.svg)](https://github.com/prisma/prisma-engines/actions/workflows/test-schema-engine.yml)
[![Cargo docs](https://github.com/prisma/prisma-engines/actions/workflows/on-push-to-main.yml/badge.svg)](https://github.com/prisma/prisma-engines/actions/workflows/on-push-to-main.yml)

This repository contains a collection of engines that power the core stack for
[Prisma](https://github.com/prisma/prisma), most prominently [Prisma
Client](https://www.prisma.io/client) and [Prisma
Migrate](https://www.prisma.io/migrate).

If you're looking for how to install Prisma or any of the engines, the [Getting
Started](https://www.prisma.io/docs/getting-started) guide might be useful.

This document describes some of the internals of the engines, and how to build
and test them.

## What's in this repository

This repository contains the following core components:

- _Query compiler_ – compiles Prisma Client queries into executable plans (SQL + orchestration)
  that the client runs through driver adapters in JavaScript land.
- _Driver adapters & executor harness_ – TypeScript utilities that load query plans, talk to
  database drivers, and expose the legacy protocol for existing tooling.
- _Schema engine_ – creates and runs migrations, and performs introspection.
- _Prisma Format_ – historically a formatter for Prisma schemas, now also serves LSP features.

Additionally, the _psl_ (Prisma Schema Language) is the library that defines how the language looks,
how it's parsed, etc.

You'll also find:

- _libs_, for various (small) libraries such as macros, user facing errors,
  various connector/database-specific libraries, etc.
- a `docker-compose.yml` file that's helpful for running tests and bringing up
  containers for various databases
- a `shell.nix` file for bringing up all dependencies and making it easy to
  build the code in this repository (the use of this file and `nix` is
  entirely optional, but can be a good and easy way to get started)
- an `.envrc` file to make it easier to set everything up, including the `nix
shell`

## Documentation

The [API docs (cargo doc)](https://prisma.github.io/prisma-engines/) are
published on our fabulous repo page.

## Building Prisma Engines

**Prerequisites:**

- Installed the latest stable version of the Rust toolchain. You can get the
  toolchain at [rustup](https://rustup.rs/) or the package manager of your
  choice.
- Linux only: OpenSSL is required to be installed.
- Installed [direnv](https://github.com/direnv/direnv), then `direnv allow` on
  the repository root.
  - Make sure direnv is [hooked](https://direnv.net/docs/hook.html) into your shell
  - Alternatively: Load the defined environment in `./.envrc` manually in your
    shell.

Note for nix users: it should be enough to `direnv allow`.
**How to build:**

To build all engines, simply execute `cargo build` on the repository root. This
builds non-production debug binaries. If you want to build the optimized
binaries in release mode, the command is `cargo build --release`.

Depending on how you invoked `cargo` in the previous step, you can find the compiled binaries inside
the repository root in the `target/debug` (without `--release`) or `target/release` directories (with
`--release`):

| Prisma Component | Path to Binary                            |
| ---------------- | ----------------------------------------- |
| Schema Engine    | `./target/[debug\|release]/schema-engine` |
| Prisma Format    | `./target/[debug\|release]/prisma-fmt`    |

The query compiler is a library crate. To produce the Wasm bundles that power the JS runtime, use
`make build-qc-wasm`. Driver adapters are compiled via `make build-driver-adapters-kit-qc`.

## Prisma Schema Language

The _Prisma Schema Language_ is a library which defines the data structures and
parsing rules for prisma files, including the available database connectors. For
more technical details, please check the [library README](./psl/README.md).

The PSL is used throughout the schema engine, as well as prisma format. The DataModel (DML), which
is an annotated version of the PSL, is also used as input for the query compiler and driver adapters.

## Query Compiler & Driver Adapters

Prisma Client now executes queries through the query compiler and TypeScript driver adapters:

- The Rust query compiler consumes the DML and produces query plans describing the SQL and
  orchestration steps required to satisfy a Prisma query.
- Driver adapters (see `libs/driver-adapters`) wrap database drivers in JavaScript. They are
  used by the `@prisma/client-engine-runtime` package in the main repo which implements the
  query plan interpreter and transaction management. Driver adapters are also used directly
  from Rust by the early stage work-in-progress Wasm port of the schema engine.
- The connector test kit (`query-engine/connector-test-kit-rs`) exercises this end-to-end by spawning the
  executor process and driving requests through the adapters.

You will typically touch three layers when working on the query stack:

- Rust planner logic (`query-compiler`, `query-core`, `query-structure`, etc.).
- The driver adapter executor (`libs/driver-adapters/executor`).
- Integration tests (`cargo test -p query-engine-tests`, usually via `make dev-*-qc`).

There is no standalone query engine binary anymore. The compatibility harness lives in JavaScript and is
bundled from this repository using `make build-driver-adapters-kit-qc`.

## Schema Engine

The _Schema Engine_ does a couple of things:

- creates new migrations by comparing the prisma file with the current state of
  the database, in order to bring the database in sync with the prisma file
- run these migrations and keeps track of which migrations have been executed
- (re-)generate a prisma schema file starting from a live database

The engine uses:

- the prisma files, as the source of truth
- the database it connects to, for diffing and running migrations, as well as
  keeping track of migrations in the `_prisma_migrations` table
- the `prisma/migrations` directory which acts as a database of existing
  migrations

## Prisma format

Prisma format can format prisma schema files. It also comes as a Wasm module via
a node package. You can read more [here](./prisma-schema-wasm/README.md).

## Debugging

When trying to debug code, here's a few things that might be useful:

- use the language server; being able to go to definition and reason about code
  can make things a lot easier,
- add `dbg!()` statements to validate code paths, inspect variables, etc.,
- you can control the amount of logs you see, and where they come from using the
  `RUST_LOG` environment variable; see [the documentation](https://docs.rs/env_logger/0.9.1/env_logger/#enabling-logging)

## Testing

There are two test suites for the engines: Unit tests and
integration tests.

- **Unit tests**: They test internal
  functionality of individual crates and components.

  You can find them across the whole codebase, usually in `./tests` folders at
  the root of modules. These tests can be executed via `cargo test`. Note that
  some of them will require the `TEST_DATABASE_URL` enviornment variable set up.

- **Integration tests**: They run GraphQL/JSON requests through the driver adapter executor
  (wrapping the query compiler) and assert that the responses match expectations.

  You can find them at `./query-engine/connector-test-kit-rs`.

> [!NOTE]
> Help needed: document how to run
> - `quaint` tests
> - schema engine tests
>
> This can be a good first contribution.

### Run unit tests

To run unit tests for the whole workspace (except crates that require external services such as
`quaint`, `sql-migration-tests`, or the connector test kit), use:

```bash
make test-unit
```

This target wires up the appropriate `--exclude` list. If you prefer plain cargo, replicate the
exclusions used in the Makefile when invoking `cargo test --workspace --all-features`.

### Set up & run connector test kit (QC)

**Prerequisites:**

- Rust toolchain
- Docker (for SQL connectors)
- Node.js ≥ 20 and pnpm (driver adapters)
- `direnv allow` in the repository root, or load `.envrc` manually

**Setup:**

Use the `dev-*-qc` helpers to spin up a database (when needed), build the query-compiler Wasm, build
the driver adapters, and write the `.test_config` consumed by the connector test kit:

- `make dev-pg-qc`
- `make dev-pg-cockroachdb-qc`
- `make dev-mssql-qc`
- `make dev-planetscale-qc`
- `make dev-mariadb-qc`
- `make dev-libsql-qc`
- `make dev-better-sqlite3-qc`
- `make dev-d1-qc`
- `make dev-neon-qc`

The non-`*-qc` helpers (e.g. `make dev-postgres13`) are still available when you only need a database,
but they do not build driver adapters for you.

_On Windows without WSL:_ replicate what the Make targets do manually (start the container, run
`make build-qc-wasm`, run `make build-driver-adapters-kit-qc`, and create `.test_config`).

**Run:**

```bash
cargo test -p query-engine-tests -- --nocapture
```

Set `DRIVER_ADAPTER=<adapter>` when invoking `make test-qe` to run against a specific adapter, e.g.:

```bash
DRIVER_ADAPTER=pg make test-qe
```

Refer to the [connector test kit guide](./query-engine/connector-test-kit-rs/README.md) for the full
list of adapters, environment variables, and troubleshooting notes.

### Testing driver adapters

Please refer to the [Testing driver adapters](./query-engine/connector-test-kit-rs/README.md)
section in the connector-test-kit-rs README.

**ℹ️ Important note on developing features that require changes to both the query compiler and driver adapter code**

`make test-qe` (optionally with `DRIVER_ADAPTER=...`) ensures you have `prisma/prisma` checked out
next to this repository. The driver adapter sources are symlinked from there so that engines and
client stay in lockstep.

When working on a feature or bugfix spanning adapters and query-compiler code, you will need sibling
PRs in `prisma/prisma` and `prisma/prisma-engines`. Locally, each time you run
`DRIVER_ADAPTER=$adapter make test-qe`, tests use the adapters built from your local `../prisma`
clone.

In CI we need to denote which branch of `prisma/prisma` should be consumed. By default CI clones the
`v7` branch, which will not include your local adapter changes. To test in integration, add the
following tag to your PR description on a separate line:

```
/prisma-branch your/branch
```

Replace `your/branch` with the name of your branch in the `prisma` repository.

GitHub actions will then pick up the branch name and use it to clone that branch's code of prisma/prisma, and build the driver adapters code from there.

When it's time to merge the sibling PRs, you'll need to merge the prisma/prisma PR first, so when merging the engines PR you have the code of the adapters ready in prisma/prisma `v7` branch.

### Testing engines in `prisma/prisma`

You can trigger releases from this repository to npm that can be used for testing the engines in `prisma/prisma` either automatically or manually:

#### Automated integration releases from this repository to npm

Any branch name starting with `integration/` will, first, run the full test suite in GH Actions and, second, run the release workflow (build and upload engines to S3 & R2).
To trigger the release on any other branch, you have two options:

- Either run [build-engines](https://github.com/prisma/prisma-engines/actions/workflows/build-engines.yml) workflow on a specified branch manually.
- Or add `[integration]` string anywhere in your commit messages/

The journey through the pipeline is the same as a commit on the `main` branch.

- It will trigger [`prisma/engines-wrapper`](https://github.com/prisma/engines-wrapper) and publish a new [`@prisma/engines-version`](https://www.npmjs.com/package/@prisma/engines-version) npm package but on the `integration` tag.
- Which triggers [`prisma/prisma`](https://github.com/prisma/prisma) to create a `chore(Automated Integration PR): [...]` PR with a branch name also starting with `integration/`
- Since in `prisma/prisma` we also trigger the publish pipeline when a branch name starts with `integration/`, this will publish all `prisma/prisma` monorepo packages to npm on the `integration` tag.
- Our [ecosystem-tests](https://github.com/prisma/ecosystem-tests/) tests will automatically pick up this new version and run tests, results will show in [GitHub Actions](https://github.com/prisma/ecosystem-tests/actions?query=branch%3Aintegration)

This end to end will take minimum ~1h20 to complete, but is completely automated :robot:

Notes:

- tests and publishing workflows are run in parallel in both `prisma/prisma-engines` and `prisma/prisma` repositories. So, it is possible that the engines would be published and only then test suite will
  discover a defect. It is advised that to keep an eye on both test and publishing workflows.

#### Manual integration releases from this repository to npm

Additionally to the automated integration release for `integration/` branches, you can also trigger a publish by pushing a commit with the content `[integration]`.

## Parallel rust-analyzer builds

When rust-analzyer runs `cargo check` it will lock the build directory and stop any cargo commands from running until it has completed. This makes the build process feel a lot longer. It is possible to avoid this by setting a different build path for
rust-analyzer. To avoid this. Open VSCode settings and search for `Check on Save: Extra Args`. Look for the `Rust-analyzer › Check On Save: Extra Args` settings and add a new directory for rust-analyzer. Something like:

```
--target-dir:/tmp/rust-analyzer-check
```

## Community PRs: create a local branch for a branch coming from a fork

To trigger an [Automated integration releases from this repository to npm](#automated-integration-releases-from-this-repository-to-npm) or [Manual integration releases from this repository to npm](#manual-integration-releases-from-this-repository-to-npm) branches of forks need to be pulled into this repository so the Github Actions job is triggered. You can use these GitHub and git CLI commands to achieve that easily:

```
gh pr checkout 4375
git checkout -b integration/sql-nested-transactions
git push --set-upstream origin integration/sql-nested-transactions
```

If there is a need to re-create this branch because it has been updated, deleting it and re-creating will make sure the content is identical and avoid any conflicts.

```
git branch --delete integration/sql-nested-transactions
gh pr checkout 4375
git checkout -b integration/sql-nested-transactions
git push --set-upstream origin integration/sql-nested-transactions --force
```

## Security

If you have a security issue to report, please contact us at [security@prisma.io](mailto:security@prisma.io?subject=[GitHub]%20Prisma%202%20Security%20Report%20Engines)
