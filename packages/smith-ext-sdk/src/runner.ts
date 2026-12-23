import { Console } from "node:console";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { isRecord } from "./protocol.ts";
import type { ExtensionModule } from "./sdk.ts";
import { ExtensionServer } from "./server.ts";

function extractExtensionModule(loaded: unknown): ExtensionModule {
  if (!isRecord(loaded)) {
    throw new Error("Extension entrypoint did not export an object");
  }
  const candidate = loaded["extension"] ?? loaded["default"];
  if (
    !isRecord(candidate) ||
    !isRecord(candidate["descriptor"]) ||
    typeof candidate["setup"] !== "function"
  ) {
    throw new Error(
      "Extension entrypoint must export `extension` or default export created by `defineExtension(...)`",
    );
  }
  return candidate as unknown as ExtensionModule;
}

async function main(): Promise<void> {
  // no-excuse-ok: catch
  const entry = process.argv[2];
  if (entry === undefined || entry.trim().length === 0) {
    process.stderr.write("usage: smith-ext-runner <extension-entry.ts>\n");
    process.exit(2);
  }
  // Standard output carries the protocol. Anything an extension prints goes
  // to standard error, which Smith keeps for `/extensions`.
  globalThis.console = new Console({ stdout: process.stderr, stderr: process.stderr });
  try {
    const resolved = pathToFileURL(resolve(entry)).href;
    const loaded: unknown = await import(resolved);
    const extension = extractExtensionModule(loaded);
    const server = new ExtensionServer(extension, process.stdin, process.stdout);
    await server.run();
    // An open timer or socket must not keep a stopped extension alive.
    process.stdout.write("", () => process.exit(0));
  } catch (error) {
    const message = error instanceof Error ? error.stack ?? error.message : String(error);
    process.stderr.write(`smith-ext-runner fatal: ${message}\n`);
    process.exit(1);
  }
}

void main();
