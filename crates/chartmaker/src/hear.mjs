// Runs in the engine's Node.js, using the engine's own code: how likely each
// letter is at each moment of a singer's voice, and where words split into
// syllables. What to make of that is up to Chartmaker.
//
// hear.mjs ENGINE_FOLDER JOB_FILE

import { createRequire, registerHooks } from "node:module";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const RATE = 16000;
// The sound goes through in pieces, each heard with a bit of what's around it.
const PIECE = 12 * RATE;
const AROUND = 2 * RATE;

const [engine, jobFile] = process.argv.slice(2);
const job = JSON.parse(readFileSync(jobFile, "utf8"));
const root = join(engine, "engine");
const lib = createRequire(join(root, "bin", "autochart-engine.cjs"))("../lib/onnx");
// For Japanese, which needs a package that isn't here.
registerHooks({
  resolve: (name, context, next) => name === "wanakana"
    ? { url: "data:text/javascript,export const toRomaji = String, toHiragana = String;", shortCircuit: true }
    : next(name, context),
});
const runtime = await import(pathToFileURL(join(root, "lib", "onnx", "runtime.mjs")).href);
const lyrics = await import(pathToFileURL(join(engine, "src", "lib", "chart", "lyrics.js")).href);

const bytes = readFileSync(job.voice);
const voice = new Float32Array(bytes.buffer, bytes.byteOffset, bytes.byteLength >> 2);
const session = await lib.loadAligner(await lib.loadModelsManifest(root, job.engine), job.device);

const rows = [];
let classes = 0;
let perRow = 0;
for (let at = 0; at < voice.length; at += PIECE) {
  const from = Math.max(0, at - AROUND);
  const until = Math.min(voice.length, at + PIECE + AROUND);
  const piece = voice.slice(from, until);
  if (piece.length < RATE / 2) break;
  const out = await runtime.runSession(session, { wav: runtime.tensor("float32", piece, [1, piece.length]) });
  const data = await out.logp.getData();
  const frames = out.logp.dims[1];
  classes = out.logp.dims[2];
  perRow ||= Math.round(piece.length / frames);
  const first = Math.round((at - from) / perRow);
  // Only the last piece goes to the end, or that would be there twice.
  const last = at + PIECE >= voice.length ? frames : Math.min(frames, first + Math.round(PIECE / perRow));
  rows.push(Buffer.from(Float32Array.from(data.subarray(first * classes, last * classes)).buffer));
}
writeFileSync(job.letters, Buffer.concat(rows));
const words = Object.fromEntries(job.words.map((word) => [word, lyrics.syllabify(word)]));
writeFileSync(job.result, JSON.stringify({ classes, seconds_per_row: perRow / RATE, words }));
