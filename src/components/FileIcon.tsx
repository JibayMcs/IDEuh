import { basename } from "../lib/api";
import { fileIconUrl } from "../lib/fileIcons";

/** Icône d'un fichier (ou d'un dossier) selon son nom et le thème. */
export default function FileIcon(props: { path: string; dir?: boolean; ignored?: boolean }) {
  return (
    <img class="file-icon" src={fileIconUrl(basename(props.path), props.dir, props.ignored)} alt="" draggable={false} />
  );
}
