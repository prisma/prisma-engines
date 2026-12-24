import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const providers = [
  'postgresql',
  'sqlite',
  'mysql',
  'kingbase-mysql',
  'kingbase-oracle',
  'sqlserver',
  'cockroachdb',
]
const version = process.env.ENGINE_BUNDLE_VERSION || '7.10.0-kb.7'
const action = process.argv[2] || 'pack'
if (!['pack', 'verify', 'dry-run', 'publish'].includes(action))
  throw new Error('Expected pack, verify, dry-run or publish')
if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version))
  throw new Error('Invalid ENGINE_BUNDLE_VERSION')
const tag = process.env.NPM_DIST_TAG || 'latest'
if (!/^[a-z][a-z0-9._-]*$/i.test(tag)) throw new Error('Invalid NPM_DIST_TAG')
if (process.argv.length > 3) throw new Error('Unexpected arguments')
const artifact = join(
  root,
  'target',
  'engine-bundle',
  'prisma-kb-engine-bundle-' + version + '.tgz',
)
const run = (cmd, args, opts = {}) =>
  execFileSync(cmd, args, { cwd: root, stdio: 'inherit', ...opts })

async function verify(dir) {
  const local = createRequire(join(dir, 'package.json'))
  const manifest = local('./package.json')
  assert.equal(manifest.name, '@prisma-kb/engine-bundle')
  assert.equal(manifest.version, version)
  const schema = local('./prisma-schema-wasm')
  assert.equal(schema.format('meow', '{}'), 'meow')
  for (const provider of providers) {
    const datamodel =
      'datasource db {\n  provider = "' +
      provider +
      '"\n}\nmodel Example {\n  id Int @id\n}\n'
    assert.match(schema.format(datamodel, '{}'), /model Example/)
    const dmmf = JSON.parse(
      schema.get_dmmf(
        JSON.stringify({ prismaSchema: [['schema.prisma', datamodel]] }),
      ),
    )
    assert.equal(dmmf.datamodel.models[0].name, 'Example')
    for (const build of ['fast', 'small']) {
      const base = join(
        dir,
        'query-compiler-wasm',
        provider,
        'query_compiler_' + build,
      )
      const glue = await import(pathToFileURL(base + '_bg.js'))
      const module = new WebAssembly.Module(readFileSync(base + '_bg.wasm'))
      const imports = Object.fromEntries(
        WebAssembly.Module.imports(module).map(({ module }) => [module, glue]),
      )
      const instance = new WebAssembly.Instance(module, imports)
      glue.__wbg_set_wasm(instance.exports)
      instance.exports.__wbindgen_start?.()
      const adapterProvider =
        { postgresql: 'postgres', cockroachdb: 'postgres' }[provider] ||
        provider
      const compiler = new glue.QueryCompiler({
        datamodel,
        provider: adapterProvider,
        connectionInfo: { supportsRelationJoins: false },
      })
      try {
        const plan = compiler.compile(
          JSON.stringify({
            modelName: 'Example',
            action: 'findMany',
            query: { arguments: {}, selection: { id: true } },
          }),
        )
        assert.ok(plan && typeof plan === 'object')
      } finally {
        compiler.free()
      }
    }
    console.log(
      provider + ': schema parsing and fast/small query compilation OK',
    )
  }
}

async function verifyTarball() {
  const temp = mkdtempSync(join(tmpdir(), 'prisma-kb-engine-check-'))
  try {
    run('tar', ['-xzf', artifact, '-C', temp])
    await verify(join(temp, 'package'))
    writeFileSync(join(temp, 'package.json'), '{"private":true}')
    run(
      'npm',
      [
        'install',
        '--ignore-scripts',
        '--no-audit',
        '--no-fund',
        '--package-lock=false',
        artifact,
      ],
      { cwd: temp },
    )
    run(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        [
          "import { createRequire } from 'node:module'",
          'const require = createRequire(import.meta.url)',
          "const schema = require('@prisma-kb/engine-bundle/prisma-schema-wasm')",
          "if (schema.format('meow', '{}') !== 'meow') throw Error('Invalid schema entry')",
          "const glue = await import('@prisma-kb/engine-bundle/query-compiler-wasm/kingbase-mysql/query_compiler_fast_bg.js')",
          "if (typeof glue.QueryCompiler !== 'function') throw Error('Invalid compiler entry')",
          "require.resolve('@prisma-kb/engine-bundle/prisma-schema-wasm/src/prisma_schema_build_bg.wasm')",
          "require.resolve('@prisma-kb/engine-bundle/query-compiler-wasm/kingbase-oracle/query_compiler_small_bg.wasm')",
        ].join('\n'),
      ],
      { cwd: temp },
    )
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
}

if (action !== 'verify') {
  const profile = process.env.WASM_BUILD_PROFILE || 'release'
  const commit = execFileSync('git', ['rev-parse', 'HEAD'], {
    cwd: root,
    encoding: 'utf8',
  }).trim()
  const env = {
    ...process.env,
    WASM_BUILD_PROFILE: profile,
    QE_WASM_VERSION: version,
  }
  if (profile === 'release' || profile === 'profiling') {
    env.WASM_OPT = execFileSync('bash', ['scripts/ensure-wasm-opt.sh'], {
      cwd: root,
      env,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'inherit'],
    }).trim()
  }
  run(
    'make',
    [
      'build-schema-wasm',
      'PROFILE=' + profile,
      'SCHEMA_WASM_VERSION=' + version,
    ],
    { env },
  )
  run('make', ['build-qc-wasm-fast', 'build-qc-wasm-small'], { env })
  const temp = mkdtempSync(join(tmpdir(), 'prisma-kb-engine-pack-'))
  try {
    for (const [from, to] of [
      ['target/prisma-schema-wasm', 'prisma-schema-wasm'],
      ['query-compiler/query-compiler-wasm/pkg', 'query-compiler-wasm'],
    ]) {
      cpSync(join(root, from), join(temp, to), { recursive: true })
      const manifest = JSON.parse(
        readFileSync(join(temp, to, 'package.json'), 'utf8'),
      )
      assert.equal(manifest.version, version)
      manifest.private = true
      delete manifest.scripts
      writeFileSync(
        join(temp, to, 'package.json'),
        JSON.stringify(manifest, null, 2) + '\n',
      )
    }
    cpSync(join(root, 'LICENSE'), join(temp, 'LICENSE'))
    cpSync(
      join(root, 'scripts/engine-bundle-README.md'),
      join(temp, 'README.md'),
    )
    writeFileSync(
      join(temp, 'package.json'),
      JSON.stringify(
        {
          name: '@prisma-kb/engine-bundle',
          version,
          description: 'Schema and query compiler Wasm for Prisma KingbaseES',
          license: 'Apache-2.0',
          repository: {
            type: 'git',
            url: 'https://github.com/king-db/prisma-engines-kingbase.git',
          },
          prisma: { enginesVersion: commit, wasmBuildProfile: profile },
          exports: {
            './package.json': './package.json',
            './prisma-schema-wasm': {
              types: './prisma-schema-wasm/src/prisma_schema_build.d.ts',
              default: './prisma-schema-wasm/src/prisma_schema_build.js',
            },
            './prisma-schema-wasm/*': './prisma-schema-wasm/*',
            './query-compiler-wasm/package.json':
              './query-compiler-wasm/package.json',
            './query-compiler-wasm/*': './query-compiler-wasm/*',
          },
          files: [
            'prisma-schema-wasm',
            'query-compiler-wasm',
            'README.md',
            'LICENSE',
          ],
          publishConfig: { access: 'public' },
        },
        null,
        2,
      ) + '\n',
    )
    await verify(temp)
    mkdirSync(join(root, 'target/engine-bundle'), { recursive: true })
    run(
      'npm',
      [
        'pack',
        '--ignore-scripts',
        '--pack-destination',
        join(root, 'target/engine-bundle'),
      ],
      { cwd: temp },
    )
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
}
await verifyTarball()
console.log(artifact)
if (action === 'publish' || action === 'dry-run') {
  run('npm', [
    'publish',
    artifact,
    '--access',
    'public',
    '--tag',
    tag,
    ...(action === 'dry-run' ? ['--dry-run'] : []),
  ])
}
