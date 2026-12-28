#!/usr/bin/env node
// Create3D MCP server for Node.js. Usage: create3d-mcp [folder for projects]
// Stdout carries protocol messages only.

import { homedir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { Server } from "./server.js";

const folder = process.argv[2] || path.join(homedir(), "Documents", "Create3D");
let server;
try {
  server = await Server.start(folder);
} catch (error) {
  console.error(`create3d-mcp cannot use the folder ${folder}: ${error.message}`);
  process.exit(1);
}

const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
let written = Promise.resolve();
input.on("line", (line) => {
  if (!line.trim()) return;
  const answer = server.answer(line).catch((error) => {
    console.error(error);
    return "";
  });
  written = written.then(async () => {
    const text = await answer;
    if (text) process.stdout.write(text + "\n");
  });
});
input.on("close", async () => {
  await written;
  // Everything must be written before the end.
  process.stdout.write("", () => process.exit(0));
});
