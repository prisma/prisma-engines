# Prisma Engines — KingbaseES

本仓库为 Prisma Engines 提供金仓 KingbaseES 适配，包含模型校验、查询计划编译、迁移与表结构反查。应用安装和使用示例见配套的 [Prisma ORM Kingbase 仓库](https://github.com/king-db/prisma-orm-kingbase/tree/7.10.0_kingbase)。

| 数据库模式      | Prisma provider   | 已验证环境      |
| --------------- | ----------------- | --------------- |
| MySQL 兼容模式  | `kingbase-mysql`  | R3 V009R003C018 |
| Oracle 兼容模式 | `kingbase-oracle` | R2 V009R002C016 |

## 适配范围

- PSL：模型校验、原生类型和连接器能力声明。
- SQL 构建与渲染：查询 AST、方言、参数和结果类型处理。
- Query Compiler：将 Prisma 查询编译为查询计划，由框架的 TypeScript 查询解释器和驱动适配器执行。
- 原生 Schema Engine：表结构反查、迁移 SQL 生成和执行。

Prisma 7 的连接 URL 在框架项目的 `prisma.config.ts` 中配置，`schema.prisma` 的 datasource 中只指定 provider 等模型配置。直接调用原生 Schema Engine 时，通过 `--datasource` JSON 参数传入 `url` 和可选的 `shadowDatabaseUrl`。

## 获取源码与本地构建

```sh
git clone --branch 7.10.0_kingbase https://github.com/king-db/prisma-engines-kingbase.git
cd prisma-engines-kingbase
```

本节及后续命令均在仓库根目录执行，使用 Bash。构建所需工具如下：

| 用途                       | 前提                                                                            |
| -------------------------- | ------------------------------------------------------------------------------- |
| Rust 构建和测试            | Rustup，以及仓库 `rust-toolchain.toml` 指定的工具链和目标                       |
| Linux 原生构建             | C/C++ 编译工具、OpenSSL 开发库、`pkg-config`                                    |
| Windows 原生构建           | MSVC 工具链；运行 Bash 脚本还需相应命令行环境                                   |
| Wasm 打包、校验和 npm 发布 | Node.js 22、npm、Git、Bash、`make`、`jq`、`tar`、`gzip`、`curl` 和 GNU coreutils（含 `numfmt`） |
| Wasm 绑定生成              | 与 `Cargo.lock` 中 `wasm-bindgen` 版本匹配的 `wasm-bindgen-cli`                 |
| release Wasm 优化          | 支持 `--gsi` 和 `--gufa-optimizing` 的 Binaryen `wasm-opt`                      |

构建本机平台的原生 Schema Engine：

```sh
cargo build --release --locked -p schema-engine-cli
```

Linux/macOS 产物为 `target/release/schema-engine`，Windows 产物为 `target/release/schema-engine.exe`。Linux 已安装系统 OpenSSL 时，可在同一终端执行 `export OPENSSL_NO_VENDOR=1`，让后续构建和测试使用系统库。

Wasm 发布脚本会检查优化工具。Linux x86_64 上如果现有 `wasm-opt` 不兼容，会通过 `curl` 下载 Binaryen 124 到 `target/tools` 缓存。也可通过 `WASM_OPT=/绝对路径/wasm-opt` 指定工具；其他平台需自行安装兼容版本。

## Wasm 打包和 npm 发布

本仓库对外发布一个 npm 包 `@prisma-kb/engine-bundle`：

| 产物                      | 包内入口或分发方式                                         |
| ------------------------- | ---------------------------------------------------------- |
| Schema 解析、校验和格式化 | `@prisma-kb/engine-bundle/prisma-schema-wasm`              |
| 查询计划编译              | `@prisma-kb/engine-bundle/query-compiler-wasm/<provider>/` |

Schema 模块使用 CommonJS，查询编译器使用 ESM。每个 provider 均包含 fast 和 small 两套 JS、类型声明及 Wasm，加载时使用同一套构建文件。应用安装配套的 `prisma-kb` 框架包，Wasm 包由框架维护者作为构建依赖使用。

原生 Schema Engine 单独按平台构建，由维护者手动打包并上传到框架使用的引擎镜像；统一 npm 包仅包含上表中的 Wasm 组件。

### 设置发布版本

在同一终端设置本次版本，将占位内容替换为尚未发布的新版本号：

```sh
export ENGINE_BUNDLE_VERSION="<待发布的新版本号>"
```

后续命令都使用这个变量。npm 已发布的版本号不能重复发布；`latest` 是发布标签，不会自动生成新版本号。不要直接沿用脚本中的历史默认版本。

### 本地打包和校验

```sh
make pack-engine-bundle
make verify-engine-bundle
```

打包会构建 Schema Wasm、七个 provider 的 fast/small Query Compiler，并检查模型解析和查询计划编译。校验命令还会在临时项目中安装本地包，检查包入口和 Wasm 文件。产物位于 `target/engine-bundle/prisma-kb-engine-bundle-<版本>.tgz`。

默认使用 release 构建。开发验证可设置 `WASM_BUILD_PROFILE=dev`，正式分发使用 release。包内通过 `prisma.enginesVersion` 和 `prisma.wasmBuildProfile` 记录源码提交和构建配置。

### 发布

登录具有 `@prisma-kb/engine-bundle` 发布权限的 npm 账号。需要先模拟发布时执行：

```sh
NPM_DIST_TAG=latest make publish-engine-bundle-dryrun
```

正式发布执行：

```sh
NPM_DIST_TAG=latest make publish-engine-bundle
```

正式发布命令已包含构建、校验和 npm 发布，前面的打包、校验及模拟发布命令用于独立检查，不要求发布前逐条重复执行。

### 与框架配套更新

1. 从已提交的目标源码修订构建所需平台的原生 Schema Engine，手动打包上传，并确认框架使用的镜像文件可下载。
2. 从配套源码构建并发布新版本 `@prisma-kb/engine-bundle`。
3. 在框架仓库更新 Wasm 构建依赖和原生引擎修订，核对实际产物对应的源码。
4. 构建并回归验证框架，再发布 `prisma-kb`。

只提交引擎源码不会自动更新已发布 npm 包中的 Wasm，也不会自动更换框架使用的引擎版本。

## 兼容性说明

全文检索接受金仓原生 `tsquery` 表达式。MySQL 兼容模式使用 `simple` 配置并支持 Prisma 管理的 `@@fulltext` 索引；Oracle 兼容模式使用数据库默认配置，不提供 `@@fulltext`。类型转换、聚合和溢出行为遵循数据库原生规则。

KES 迁移和反查使用原生 Schema Engine。`schema-engine/schema-engine-wasm` 是上游的另一个实验模块，不是当前 KES 迁移使用的 Wasm 入口。

下方保留上游开发文档供参考；KES 的构建和发布流程以上述说明为准。

<details>
<summary>上游 Prisma Engines 开发文档（英文）</summary>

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

</details>
