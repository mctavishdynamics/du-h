// The question before a video goes to the converter of the server.

import { createSignal, For } from "solid-js";
import type { Lines } from "../core/lent";
import { Dialog } from "./parts";

const LINES = [[720, "720 lines", "At most about 2 megabits per second."], [360, "360 lines", "At most about half a megabit per second, for a slow connection."]] as const;

export function Lend(p: { onYes(lines: Lines): void; onClose(): void }) {
  const [lines, setLines] = createSignal<Lines>(720);
  return (
    <Dialog title="Let the server convert this video?" alert onClose={p.onClose} footer={
      <>
        <button class="btn" onClick={p.onClose}>Cancel</button>
        <button class="btn" onClick={() => p.onYes(lines())}>Let it convert</button>
      </>
    }>
      <p>The server gets the key of this one video, makes the video smaller, and sends it to you while you watch. It gets no other key.</p>
      <div class="ways" role="radiogroup" aria-label="How large the picture is">
        <For each={LINES}>
          {([n, name, text]) => (
            <label class="check">
              <input type="radio" name="lines" checked={lines() === n} onChange={() => setLines(n)} />
              <span>{name}<br /><span class="dim">{text}</span></span>
            </label>
          )}
        </For>
      </div>
      <p>It keeps the key and the video only in memory. It forgets both when you stop, when you lock, or after 3 minutes without a player.</p>
      <p>Whoever controls the server can read the video meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.</p>
    </Dialog>
  );
}
