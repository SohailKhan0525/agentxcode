import { createReadStream, createWriteStream } from "node:fs"
import { mkdir } from "node:fs/promises"
import { pipeline } from "node:stream/promises"
import { createBrotliCompress, constants } from "node:zlib"

const [file, name] = process.argv.slice(2)
await mkdir("out", { recursive: true })
await pipeline(createReadStream(file), createBrotliCompress({
  params: { [constants.BROTLI_PARAM_QUALITY]: 6 },
}), createWriteStream("out/" + name + ".br", { flags: "wx" }))
