// The question before a video goes to the converter of the server.

import type { Lines } from "../core/lent";
import { Dialog } from "./parts";

export function Lend(p: { lines: Lines; onYes(): void; onClose(): void }) {
  return (
    <Dialog title="Let the server convert it while you watch?" alert onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Cancel</button>
        <button class="btn" onClick={p.onYes}>Play in {p.lines}p</button>
      </>
    }>
      <p>This video has no {p.lines}p copy. The server can make it smaller while you watch, and saves nothing. For that it gets the key of this one video, and no other key.</p>
      <p>It forgets the key when you choose Original, open another file or lock, or after 3 minutes without a player.</p>
      <p>Whoever controls the server can read the video meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.</p>
    </Dialog>
  );
}
