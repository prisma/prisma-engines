# @prisma-kb/engine-bundle

Prisma KingbaseES schema tools and query compiler Wasm ship in one package.

The CommonJS schema entry is @prisma-kb/engine-bundle/prisma-schema-wasm.
Compiler files use ESM under @prisma-kb/engine-bundle/query-compiler-wasm/provider/.
Each provider includes fast and small builds. Load the matching JavaScript glue
and Wasm binary together.

The package records the source revision in prisma.enginesVersion and the
build profile in prisma.wasmBuildProfile. Native Schema Engine binaries
continue to be downloaded separately from the existing platform mirror.

Applications install the companion prisma-kb framework distribution.
This package is a build dependency for framework maintainers.
