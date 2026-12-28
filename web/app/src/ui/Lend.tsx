// The question before a video or a song goes to the converter of the server.

import { SONG, type Lines } from "../core/lent";
import { Dialog } from "./parts";

export function Lend(p: { lines: Lines; onYes(): void; onClose(): void }) {
  const song = p.lines === SONG;
  const it = song ? "song" : "video";
  return (
    <Dialog title={`Let the server convert it while you ${song ? "listen" : "watch"}?`} alert onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Cancel</button>
        <button class="btn" onClick={p.onYes}>Play {song ? `at ${SONG}k` : `in ${p.lines}p`}</button>
      </>
    }>
      <p>{song ? "The server can send this song in small pieces, so that it starts sooner on a slow connection. It saves nothing." : `This video has no ${p.lines}p copy. The server can make it smaller while you watch, and saves nothing.`} For that it gets the key of this one {it}, and no other key.</p>
      <p>It forgets the key when you choose Original, open another file or lock, or after 3 minutes without a player.</p>
      <p>Whoever controls the server can read the {it} meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.</p>
    </Dialog>
  );
}
