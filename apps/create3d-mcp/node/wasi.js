// The part of WASI (wasi_snapshot_preview1) that Create3D uses, with the files of one
// folder. Node's own version crashes in some releases (seen with 22.24).

import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const ACCES = 2, BADF = 8, EXIST = 20, INVAL = 28, IO = 29, ISDIR = 31, NOENT = 44, NOTDIR = 54, NOTEMPTY = 55, PERM = 63;
const CODES = {
  EACCES: ACCES, EEXIST: EXIST, EINVAL: INVAL, EISDIR: ISDIR, ENOENT: NOENT, ENOTDIR: NOTDIR, ENOTEMPTY: NOTEMPTY,
  EPERM: PERM, EBUSY: 10, ENOSPC: 51, EROFS: 69, ENAMETOOLONG: 37, EMFILE: 33,
};
const DIRECTORY = 3, FILE = 4, TERMINAL = 2;
const ROOT = 3; // The only folder open from the start.

export class Wasi {
  #folder; #memory = null;
  /** The end of what the program printed. */
  said = "";
  /** Folders have a path only; files also the number that the system gave them. */
  #open = new Map();

  constructor(folder) {
    this.#folder = fs.realpathSync(folder);
    this.#open.set(ROOT, { path: this.#folder });
  }

  set memory(memory) { this.#memory = memory; }

  #view() { return new DataView(this.#memory.buffer); }
  /** Threads share the memory, and some functions refuse such bytes. `slice()` gives a copy that they take. */
  #bytes(at, length) { return new Uint8Array(this.#memory.buffer, at, length); }

  /** The real path of a name the program uses. Throws if it leads out of the folder. */
  #path(base, at, length) {
    const name = new TextDecoder().decode(this.#bytes(at, length).slice());
    // On Windows some names mean more than they seem to: C:, \, and streams.
    if (name.includes("\0") || (path.sep === "\\" && /[\\:]/.test(name))) throw Object.assign(new Error(), { code: "EINVAL" });
    const open = this.#open.get(base);
    const full = path.join(open.path, name);
    this.#check(full);
    // Links may lead out, and the end may not exist yet.
    for (let known = full; known !== this.#folder; known = path.dirname(known)) {
      let real;
      try {
        real = fs.realpathSync(known);
      } catch (error) {
        if (error.code !== "ENOENT") throw error;
        if (fs.lstatSync(known, { throwIfNoEntry: false })) throw Object.assign(new Error(), { code: "EPERM" }); // A dangling link.
        continue;
      }
      this.#check(real);
      break;
    }
    return full;
  }

  #check(full) {
    const steps = path.relative(this.#folder, full);
    if (path.isAbsolute(steps) || steps.split(path.sep)[0] === "..") throw Object.assign(new Error(), { code: "EPERM" });
  }

  #stat(stat, at) {
    const view = this.#view();
    this.#bytes(at, 64).fill(0);
    view.setBigUint64(at, BigInt.asUintN(64, stat.dev), true);
    view.setBigUint64(at + 8, BigInt.asUintN(64, stat.ino), true);
    view.setUint8(at + 16, stat.isDirectory() ? DIRECTORY : FILE);
    view.setBigUint64(at + 24, stat.nlink, true);
    view.setBigUint64(at + 32, stat.size, true);
    for (const [i, time] of [stat.atimeNs, stat.mtimeNs, stat.ctimeNs].entries()) view.setBigInt64(at + 40 + i * 8, time, true);
    return 0;
  }

  #vectors(at, count) {
    const view = this.#view();
    return Array.from({ length: count }, (_, i) =>
      this.#bytes(view.getUint32(at + i * 8, true), view.getUint32(at + i * 8 + 4, true)));
  }

  #calls = {
    environ_get: () => 0,
    environ_sizes_get: (count, size) => {
      this.#view().setUint32(count, 0, true);
      this.#view().setUint32(size, 0, true);
      return 0;
    },
    clock_time_get: (clock, _precision, at) => {
      const time = clock === 0 ? BigInt(Date.now()) * 1_000_000n : process.hrtime.bigint();
      this.#view().setBigUint64(at, time, true);
      return 0;
    },
    random_get: (at, length) => {
      this.#bytes(at, length).set(randomBytes(length));
      return 0;
    },
    sched_yield: () => 0,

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
      const open = this.#open.get(fd);
      if (fd >= ROOT && !open) return BADF;
      const view = this.#view();
      this.#bytes(at, 24).fill(0);
      view.setUint8(at, fd < ROOT ? TERMINAL : open.file === undefined ? DIRECTORY : FILE);
      view.setBigUint64(at + 8, 0xffffffffffffffffn, true);
      view.setBigUint64(at + 16, 0xffffffffffffffffn, true);
      return 0;
    },
    fd_filestat_get: (fd, at) => {
      const open = this.#open.get(fd);
      if (!open) return BADF;
      return this.#stat(fs.statSync(open.path, { bigint: true }), at);
    },
    fd_close: (fd) => {
      const open = this.#open.get(fd);
      if (!open) return BADF;
      this.#open.delete(fd);
      if (open.file !== undefined) fs.closeSync(open.file);
      return 0;
    },
    fd_seek: (fd, offset, whence, at) => {
      const open = this.#open.get(fd);
      if (open?.file === undefined) return BADF;
      const from = [0, open.at, whence === 2 ? fs.fstatSync(open.file).size : 0][whence];
      const to = from + Number(offset);
      if (to < 0) return INVAL;
      open.at = to;
      this.#view().setBigUint64(at, BigInt(to), true);
      return 0;
    },
    fd_read: (fd, vectors, count, readAt) => {
      const open = this.#open.get(fd);
      if (!open) return BADF;
      if (open.file === undefined) return ISDIR;
      let total = 0;
      for (const target of this.#vectors(vectors, count)) {
        const size = target.length ? fs.readSync(open.file, target, 0, target.length, open.at) : 0;
        open.at += size;
        total += size;
        if (size < target.length) break;
      }
      this.#view().setUint32(readAt, total, true);
      return 0;
    },
    fd_write: (fd, vectors, count, writtenAt) => {
      const parts = this.#vectors(vectors, count);
      const open = this.#open.get(fd);
      if (fd >= ROOT && open?.file === undefined) return BADF;
      let total = 0;
      for (const part of parts) {
        // What the program prints must not get between the messages on stdout.
        if (fd < ROOT) {
          fs.writeSync(2, part);
          this.said = (this.said + new TextDecoder().decode(part.slice())).slice(-4000);
        }
        else for (let done = 0; done < part.length;) {
          const size = fs.writeSync(open.file, part, done, part.length - done, open.append ? null : open.at);
          done += size;
          open.at += size;
        }
        total += part.length;
      }
      this.#view().setUint32(writtenAt, total, true);
      return 0;
    },
    fd_readdir: (fd, at, length, cookie, usedAt) => {
      const open = this.#open.get(fd);
      if (!open) return BADF;
      if (cookie === 0n || !open.listed) open.listed = fs.readdirSync(open.path, { withFileTypes: true });
      let used = 0;
      for (let i = Number(cookie); i < open.listed.length && used < length; i++) {
        const name = new TextEncoder().encode(open.listed[i].name);
        const entry = new Uint8Array(24 + name.length);
        const head = new DataView(entry.buffer);
        head.setBigUint64(0, BigInt(i + 1), true);
        head.setBigUint64(8, BigInt(i + 1), true);
        head.setUint32(16, name.length, true);
        head.setUint8(20, open.listed[i].isDirectory() ? DIRECTORY : FILE);
        entry.set(name, 24);
        // An entry that does not fit is cut off; the caller asks again.
        const fits = entry.subarray(0, length - used);
        this.#bytes(at + used, fits.length).set(fits);
        used += fits.length;
      }
      this.#view().setUint32(usedAt, used, true);
      return 0;
    },

    path_open: (base, _follow, at, length, flags, rights, _inheriting, fdFlags, fdAt) => {
      const [create, directory, exclusive, truncate] = [1, 2, 4, 8].map((bit) => (flags & bit) !== 0);
      const append = (fdFlags & 1) !== 0;
      const full = this.#path(base, at, length);
      const stat = fs.statSync(full, { throwIfNoEntry: false });
      if (directory && stat && !stat.isDirectory()) return NOTDIR;
      if (stat?.isDirectory() && create && exclusive) return EXIST;
      const open = { path: full, at: 0, append };
      if (!stat?.isDirectory()) {
        if (!stat && !create) return NOENT;
        const { O_RDONLY, O_RDWR, O_CREAT, O_EXCL, O_TRUNC, O_APPEND } = fs.constants;
        const writes = (rights & 64n) !== 0n || create || truncate || append; // 64: may write
        open.file = fs.openSync(full, (writes ? O_RDWR : O_RDONLY) | (create ? O_CREAT : 0) |
          (exclusive ? O_EXCL : 0) | (truncate ? O_TRUNC : 0) | (append ? O_APPEND : 0));
      }
      let fd = ROOT + 1;
      while (this.#open.has(fd)) fd++;
      this.#open.set(fd, open);
      this.#view().setUint32(fdAt, fd, true);
      return 0;
    },
    path_filestat_get: (base, _follow, at, length, statAt) =>
      this.#stat(fs.statSync(this.#path(base, at, length), { bigint: true }), statAt),
    path_create_directory: (base, at, length) => {
      fs.mkdirSync(this.#path(base, at, length));
      return 0;
    },
    path_rename: (base, at, length, newBase, newAt, newLength) => {
      fs.renameSync(this.#path(base, at, length), this.#path(newBase, newAt, newLength));
      return 0;
    },
    path_unlink_file: (base, at, length) => {
      fs.unlinkSync(this.#path(base, at, length));
      return 0;
    },
    path_remove_directory: (base, at, length) => {
      fs.rmdirSync(this.#path(base, at, length));
      return 0;
    },
  };

  /** The functions, with what the system refuses turned into WASI's error numbers. */
  imports = {
    ...Object.fromEntries(Object.entries(this.#calls).map(([name, call]) => [name, (...input) => {
      try {
        return call(...input);
      } catch (error) {
        if (!error.code) throw error;
        return CODES[error.code] ?? IO;
      }
    }])),
    proc_exit: (code) => { throw new Error(`the program ended with code ${code}`); },
  };
}
