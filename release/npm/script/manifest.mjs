// Generate hashes from the build artifacts before uploading the assets or packing npm.
import { createHash } from "node:crypto"
import { createReadStream } from "node:fs"
import { writeFile } from "node:fs/promises"
import { join } from "node:path"
import releases from "../bin/assets.js"

const [, , directory, ...subset] = process.argv
if (!directory) throw new Error("Usage: node script/manifest.mjs <release-assets-directory> [platform ...]")
const sums = {}
for (const target of subset.length ? subset : releases.targets) {
  for (const { filename } of releases.assets(target)) {
    const stream = createReadStream(join(directory, filename))
    const hash = createHash("sha256")
    for await (const chunk of stream) hash.update(chunk)
    if (!stream.bytesRead) throw new Error("Empty release asset " + filename)
    sums[filename] = hash.digest("hex")
  }
}
await writeFile(new URL("../checksums.json", import.meta.url), JSON.stringify(sums, null, 2) + "\n")
