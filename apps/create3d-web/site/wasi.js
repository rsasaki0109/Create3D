// The part of WASI (wasi_snapshot_preview1) that Create3D uses, with files in memory.

const BADF = 8, EXIST = 20, INVAL = 28, ISDIR = 31, NOENT = 44, NOTDIR = 54, NOTEMPTY = 55;
const DIRECTORY = 3, FILE = 4, TERMINAL = 2;
const ROOT = 3; // The only folder open from the start.

export class Wasi {
  /** Path to contents, or to null for folders. */
  files = new Map([["/", null]]);
  #open = new Map([[ROOT, { path: "/" }]]);
  #memory = null;

  set memory(memory) { this.#memory = memory; }

  #view() { return new DataView(this.#memory.buffer); }
  #bytes(at, length) { return new Uint8Array(this.#memory.buffer, at, length); }

  #path(folder, at, length) {
    const base = this.#open.get(folder);
    const text = new TextDecoder().decode(this.#bytes(at, length));
    const steps = [];
    for (const step of `${base?.path ?? ""}/${text}`.split("/")) {
      if (step === "..") steps.pop();
      else if (step && step !== ".") steps.push(step);
    }
    return "/" + steps.join("/");
  }

  #children(path) {
    const start = path === "/" ? "/" : path + "/";
    const inside = (other) => other !== path && other.startsWith(start);
    return [...this.files.keys()].filter((p) => inside(p) && !p.slice(start.length).includes("/"));
  }

  #stat(path, at) {
    const contents = this.files.get(path);
    const view = this.#view();
    this.#bytes(at, 64).fill(0);
    view.setUint8(at + 16, contents ? FILE : DIRECTORY);
    view.setBigUint64(at + 24, 1n, true);
    view.setBigUint64(at + 32, BigInt(contents?.size ?? 0), true);
    return 0;
  }

  /** Files grow by doubling, so that many small writes stay fast. */
  #write(file, data, at) {
    const size = Math.max(file.size, at + data.length);
    if (size > file.data.length) {
      const larger = new Uint8Array(Math.max(size, file.data.length * 2));
      larger.set(file.data.subarray(0, file.size));
      file.data = larger;
    }
    file.data.set(data, at);
    file.size = size;
  }

  #vectors(at, count) {
    const view = this.#view();
    return Array.from({ length: count }, (_, i) =>
      this.#bytes(view.getUint32(at + i * 8, true), view.getUint32(at + i * 8 + 4, true)));
  }

  imports = {
    environ_get: () => 0,
    environ_sizes_get: (count, size) => {
      this.#view().setUint32(count, 0, true);
      this.#view().setUint32(size, 0, true);
      return 0;
    },
    clock_time_get: (clock, _precision, at) => {
      const ms = clock === 0 ? Date.now() : performance.now();
      this.#view().setBigUint64(at, BigInt(Math.round(ms * 1e6)), true);
      return 0;
    },
    sched_yield: () => 0,
    random_get: (at, length) => {
      for (let i = 0; i < length; i += 65536) {
        crypto.getRandomValues(this.#bytes(at + i, Math.min(65536, length - i)));
      }
      return 0;
    },
    proc_exit: (code) => { throw new Error(`the program ended with code ${code}`); },

    fd_prestat_get: (fd, at) => {
      if (fd !== ROOT) return BADF;
      this.#view().setUint32(at, 0, true);
      this.#view().setUint32(at + 4, 1, true);
      return 0;
    },
    fd_prestat_dir_name: (fd, at) => {
      if (fd !== ROOT) return BADF;
      this.#bytes(at, 1)[0] = 47; // "/"
      return 0;
    },
    fd_fdstat_get: (fd, at) => {
      const kind = fd < ROOT ? TERMINAL : this.files.get(this.#open.get(fd)?.path) ? FILE : DIRECTORY;
      if (fd > ROOT && !this.#open.has(fd)) return BADF;
      const view = this.#view();
      this.#bytes(at, 24).fill(0);
      view.setUint8(at, kind);
      view.setBigUint64(at + 8, 0xffffffffffffffffn, true);
      view.setBigUint64(at + 16, 0xffffffffffffffffn, true);
      return 0;
    },
    fd_filestat_get: (fd, at) => {
      const open = this.#open.get(fd);
      return open ? this.#stat(open.path, at) : BADF;
    },
    fd_close: (fd) => (this.#open.delete(fd) ? 0 : BADF),
    fd_read: (fd, vectors, count, readAt) => {
      const open = this.#open.get(fd);
      const file = open && this.files.get(open.path);
      if (!open) return BADF;
      if (!file) return ISDIR;
      let total = 0;
      for (const target of this.#vectors(vectors, count)) {
        const part = file.data.subarray(open.at, Math.min(file.size, open.at + target.length));
        target.set(part);
        open.at += part.length;
        total += part.length;
      }
      this.#view().setUint32(readAt, total, true);
      return 0;
    },
    fd_write: (fd, vectors, count, writtenAt) => {
      const parts = this.#vectors(vectors, count);
      let total = 0;
      if (fd < ROOT) {
        for (const part of parts) total += part.length;
        console.warn(parts.map((part) => new TextDecoder().decode(part.slice())).join(""));
      } else {
        const open = this.#open.get(fd);
        const file = open && this.files.get(open.path);
        if (!file) return BADF;
        for (const part of parts) {
          this.#write(file, part, open.append ? file.size : open.at);
          open.at += part.length;
          total += part.length;
        }
      }
      this.#view().setUint32(writtenAt, total, true);
      return 0;
    },
    fd_readdir: (fd, at, length, cookie, usedAt) => {
      const open = this.#open.get(fd);
      if (!open) return BADF;
      if (cookie === 0n) open.listed = this.#children(open.path);
      const view = this.#view();
      let used = 0;
      for (let i = Number(cookie); i < open.listed.length && used < length; i++) {
        const path = open.listed[i];
        const name = new TextEncoder().encode(path.slice(path.lastIndexOf("/") + 1));
        const entry = new Uint8Array(24 + name.length);
        const head = new DataView(entry.buffer);
        head.setBigUint64(0, BigInt(i + 1), true);
        head.setBigUint64(8, BigInt(i + 1), true);
        head.setUint32(16, name.length, true);
        head.setUint8(20, this.files.get(path) ? FILE : DIRECTORY);
        entry.set(name, 24);
        // An entry that does not fit is cut off; the caller asks again.
        const fits = entry.subarray(0, length - used);
        this.#bytes(at + used, fits.length).set(fits);
        used += fits.length;
      }
      view.setUint32(usedAt, used, true);
      return 0;
    },

    path_open: (folder, _follow, at, length, flags, _rights, _inheriting, fdFlags, fdAt) => {
      const [create, directory, exclusive, truncate] = [1, 2, 4, 8].map((bit) => (flags & bit) !== 0);
      const path = this.#path(folder, at, length);
      const known = this.files.has(path);
      if (known && create && exclusive) return EXIST;
      if (!known) {
        if (!create || directory) return NOENT;
        if (this.files.get(path.slice(0, path.lastIndexOf("/")) || "/") !== null) return NOENT;
        this.files.set(path, { data: new Uint8Array(0), size: 0 });
      }
      const file = this.files.get(path);
      if (directory && file) return NOTDIR;
      if (truncate && file) file.size = 0;
      let fd = ROOT + 1;
      while (this.#open.has(fd)) fd++;
      this.#open.set(fd, { path, at: 0, append: (fdFlags & 1) !== 0 });
      this.#view().setUint32(fdAt, fd, true);
      return 0;
    },
    path_filestat_get: (folder, _follow, at, length, statAt) => {
      const path = this.#path(folder, at, length);
      return this.files.has(path) ? this.#stat(path, statAt) : NOENT;
    },
    path_create_directory: (folder, at, length) => {
      const path = this.#path(folder, at, length);
      if (this.files.has(path)) return EXIST;
      if (this.files.get(path.slice(0, path.lastIndexOf("/")) || "/") !== null) return NOENT;
      this.files.set(path, null);
      return 0;
    },
    path_rename: (folder, at, length, newFolder, newAt, newLength) => {
      const from = this.#path(folder, at, length), to = this.#path(newFolder, newAt, newLength);
      if (!this.files.has(from)) return NOENT;
      if (this.files.has(to)) return EXIST; // Replacing is not needed here.
      if (this.files.get(to.slice(0, to.lastIndexOf("/")) || "/") !== null) return NOENT;
      if (from === "/" || to.startsWith(from + "/")) return INVAL;
      for (const path of [...this.files.keys()]) {
        if (path !== from && !path.startsWith(from + "/")) continue;
        this.files.set(to + path.slice(from.length), this.files.get(path));
        this.files.delete(path);
      }
      return 0;
    },
    path_unlink_file: (folder, at, length) => {
      const path = this.#path(folder, at, length);
      if (!this.files.has(path)) return NOENT;
      if (!this.files.get(path)) return ISDIR;
      this.files.delete(path);
      return 0;
    },
    path_remove_directory: (folder, at, length) => {
      const path = this.#path(folder, at, length);
      if (!this.files.has(path)) return NOENT;
      if (this.files.get(path)) return NOTDIR;
      if (path === "/") return INVAL;
      if (this.#children(path).length) return NOTEMPTY;
      this.files.delete(path);
      return 0;
    },
  };
}
