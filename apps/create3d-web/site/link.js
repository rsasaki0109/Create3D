// Packs a recipe and how it is looked at into the part of a link after "#", which
// browsers do not send to servers.

/** Links come from anyone; a tiny one could unpack to something huge. */
const MAX_BYTES = 1_000_000;

async function pipe(bytes, transform, limit = Infinity) {
  const chunks = [];
  let size = 0;
  for (let reader = new Blob([bytes]).stream().pipeThrough(transform).getReader(); ;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.length;
    if (size > limit) {
      reader.cancel().catch(() => {});
      throw new Error("too large");
    }
    chunks.push(value);
  }
  return new Uint8Array(await new Blob(chunks).arrayBuffer());
}

/** `shared` is { recipe: text, azimuth, elevation, time }. */
export async function pack(shared) {
  const bytes = await pipe(new TextEncoder().encode(JSON.stringify(shared)), new CompressionStream("deflate-raw"));
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return "#m=" + btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

/** What `pack` was given, or null if the link has no model. Throws if it is damaged. */
export async function unpack(hash) {
  if (!hash.startsWith("#m=")) return null;
  try {
    const binary = atob(hash.slice(3).replaceAll("-", "+").replaceAll("_", "/"));
    const bytes = await pipe(Uint8Array.from(binary, (c) => c.charCodeAt(0)), new DecompressionStream("deflate-raw"), MAX_BYTES);
    const { recipe, azimuth, elevation, time } = JSON.parse(new TextDecoder().decode(bytes));
    if (typeof recipe !== "string" || ![azimuth, elevation, time].every(Number.isFinite)) throw new Error("incomplete");
    return { recipe, azimuth, elevation, time };
  } catch {
    throw new Error("The model in this link cannot be read. The link may have been cut off; copy it again.");
  }
}
