import { createHash } from "node:crypto";
import fsDefault from "node:fs/promises";
import netDefault from "node:net";
import pathDefault from "node:path";
import { validSessionId } from "./receiver.mjs";

function digest(value) {
  return createHash("sha256").update(value).digest("hex");
}

async function ensurePrivateDirectory(fs, directory) {
  await fs.mkdir(directory, { recursive: true, mode: 0o700 });
  const stat = await fs.lstat(directory);
  const uid = typeof process.getuid === "function" ? process.getuid() : undefined;
  if (!stat.isDirectory() || stat.isSymbolicLink()) throw new Error("unsafe wake directory");
  if (uid !== undefined && stat.uid !== uid) throw new Error("wake directory is not user-owned");
  if ((stat.mode & 0o077) !== 0) throw new Error("wake directory is not private");
}

export async function createLocalTransport({ directory, sessionId, fs = fsDefault, net = netDefault, path = pathDefault, platform = process.platform }) {
  if (!path.isAbsolute(directory) || !validSessionId(sessionId)) throw new Error("invalid wake scope");
  if (platform === "win32") throw new Error("named-pipe transport is not enabled");
  await ensurePrivateDirectory(fs, directory);
  const scope = digest(sessionId);
  const address = path.join(directory, `${scope}.sock`);
  if (Buffer.byteLength(address, "utf8") > 103) throw new Error("Unix socket path exceeds macOS limit");
  const claimDirectory = path.join(directory, `${scope}.claimed`);
  await ensurePrivateDirectory(fs, claimDirectory);

  return {
    address,
    async claimOnce(itemId) {
      const filename = path.join(claimDirectory, `${digest(itemId)}.claim`);
      let handle;
      try {
        handle = await fs.open(filename, "wx", 0o600);
        await handle.writeFile(itemId, "utf8");
        await handle.sync();
        return true;
      } catch (error) {
        if (error?.code === "EEXIST") return false;
        throw error;
      } finally {
        await handle?.close();
      }
    },
    listen(handler) {
      return new Promise((resolve, reject) => {
        const server = net.createServer((socket) => {
          socket.on("error", () => socket.destroy());
          socket.setTimeout(2200, () => socket.destroy());
          let buffer = "";
          let settled = false;
          let processing = false;
          const reply = (value) => {
            if (settled) return;
            settled = true;
            socket.end(`${JSON.stringify(value)}\n`);
          };
          socket.on("data", async (chunk) => {
            if (settled || processing) return;
            buffer += chunk.toString("utf8");
            if (Buffer.byteLength(buffer, "utf8") > 4096) {
              reply({ status: "refused", reason: "request_too_large" });
              return;
            }
            const newline = buffer.indexOf("\n");
            if (newline < 0) return;
            if (newline !== buffer.length - 1) {
              reply({ status: "refused", reason: "one_request_per_connection" });
              return;
            }
            processing = true;
            try {
              reply(await handler(JSON.parse(buffer.slice(0, newline))));
            } catch {
              reply({ status: "refused", reason: "malformed_request" });
            }
          });
        });
        server.once("error", reject);
        server.listen(address, () => {
          server.removeListener("error", reject);
          fs.lstat(address).then((ownedSocket) => {
            resolve(() => new Promise((done) => server.close(async (error) => {
              if (!error) {
                try {
                  const current = await fs.lstat(address);
                  if (current.dev === ownedSocket.dev && current.ino === ownedSocket.ino) {
                    await fs.unlink(address);
                  }
                } catch {
                  // A missing or replaced path is already safe; never remove an unowned socket.
                }
              }
              done();
            })));
          }).catch((error) => {
            server.close(() => reject(error));
          });
        });
      });
    },
  };
}
