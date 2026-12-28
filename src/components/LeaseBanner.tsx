import { Show } from "solid-js";
import { leaseHolder, leaseMessage, leaseWarning, leaseWarningMessage } from "../lib/lease";
import { Lock, Warning } from "./Icon";

/**
 * Projet piloté par une autre instance : l'orchestrateur est en lecture seule. Et, quand le bail
 * n'a pas pu être pris pour une autre raison, l'avertissement qu'aucune protection n'existe.
 */
export default function LeaseBanner() {
  return (
    <>
      <Show when={leaseHolder()}>
        {(holder) => (
          <div class="banner lease-banner" role="status">
            <Lock size={13} /> {leaseMessage(holder())}
          </div>
        )}
      </Show>
      <Show when={leaseWarning()}>
        {(detail) => (
          <div class="banner lease-warning" role="status">
            <Warning size={13} /> {leaseWarningMessage(detail())}
          </div>
        )}
      </Show>
    </>
  );
}
