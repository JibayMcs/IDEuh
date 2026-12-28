import { Show } from "solid-js";
import { leaseHolder, leaseMessage } from "../lib/lease";
import { Lock } from "./Icon";

/** Projet piloté par une autre instance : l'orchestrateur est en lecture seule. */
export default function LeaseBanner() {
  return (
    <Show when={leaseHolder()}>
      {(holder) => (
        <div class="banner lease-banner" role="status">
          <Lock size={13} /> {leaseMessage(holder())}
        </div>
      )}
    </Show>
  );
}
