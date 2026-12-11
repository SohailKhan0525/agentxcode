#!/usr/bin/env node
import { main } from "../src/main.mjs"
main(process.argv.slice(2)).then((code) => {
  if (typeof code === "number") process.exitCode = code
}).catch((error) => {
  console.error("agentx: " + (error?.message || String(error)))
  process.exitCode = 1
})
