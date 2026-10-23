// Extension « Page web » : mémorise des adresses et les ouvre en onglet de l'éditeur ou dans
// le panneau latéral. Les adresses sont gardées par l'IDE (ideuh.storage), pas dans l'iframe.

const ADRESSES = "adresses";
const DERNIERE = "derniere";
const EMPLACEMENTS = { tab: "Onglet de l'éditeur", panel: "Panneau latéral" };

// Mise en forme du panneau (les variables de thème viennent de l'IDE).
const style = document.createElement("style");
style.textContent = `
  h3 { margin: 4px 0 8px; font-size: 13px; }
  form { display: grid; gap: 4px; margin-bottom: 12px; }
  input, select { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--border-soft); border-radius: 4px; padding: 3px 6px; min-width: 0; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; gap: 6px; padding: 5px 0; border-bottom: 1px solid var(--border-soft); }
  .info { flex: 1; min-width: 0; }
  .nom { font-weight: 600; }
  .detail { color: var(--text-dim); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .vide { color: var(--text-dim); }
`;
document.head.append(style);

const titre = document.createElement("h3");
titre.textContent = "Pages web";

// Formulaire d'ajout.
const form = document.createElement("form");
const champNom = Object.assign(document.createElement("input"), { placeholder: "Nom" });
const champUrl = Object.assign(document.createElement("input"), {
  type: "url",
  placeholder: "https://exemple.fr",
  required: true,
});
const choixEmplacement = document.createElement("select");
for (const [valeur, libelle] of Object.entries(EMPLACEMENTS)) {
  const option = Object.assign(document.createElement("option"), { value: valeur, textContent: libelle });
  choixEmplacement.append(option);
}
const boutonAjouter = Object.assign(document.createElement("button"), { type: "submit", textContent: "Ajouter" });
form.append(champNom, champUrl, choixEmplacement, boutonAjouter);

const liste = document.createElement("ul");
document.body.replaceChildren(titre, form, liste);

const lire = async (cle, defaut) => (await ideuh.storage.get(cle)) ?? defaut;

function ligne(adresse, index) {
  const li = document.createElement("li");
  const info = document.createElement("div");
  info.className = "info";
  const nom = Object.assign(document.createElement("div"), { className: "nom", textContent: adresse.nom });
  const detail = Object.assign(document.createElement("div"), {
    className: "detail",
    textContent: `${adresse.url} · ${EMPLACEMENTS[adresse.emplacement]}`,
  });
  info.append(nom, detail);
  const ouvrir = Object.assign(document.createElement("button"), { textContent: "Ouvrir" });
  ouvrir.addEventListener("click", () => ouvrirAdresse(adresse).catch(signaler));
  const retirer = Object.assign(document.createElement("button"), { textContent: "Retirer" });
  retirer.addEventListener("click", () => retirerAdresse(index).catch(signaler));
  li.append(info, ouvrir, retirer);
  return li;
}

async function afficherListe() {
  const adresses = await lire(ADRESSES, []);
  liste.replaceChildren(...adresses.map(ligne));
  if (!adresses.length) {
    const vide = Object.assign(document.createElement("li"), {
      className: "vide",
      textContent: "Aucune adresse enregistrée.",
    });
    liste.append(vide);
  }
}

const signaler = (err) => ideuh.notify(String(err && err.message ? err.message : err));

// Une adresse doit être une adresse web complète (http ou https).
function adresseValide(url) {
  try {
    return ["http:", "https:"].includes(new URL(url).protocol);
  } catch {
    return false;
  }
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const url = champUrl.value.trim();
  if (!adresseValide(url)) return ideuh.notify("Adresse http ou https attendue");
  const adresses = await lire(ADRESSES, []);
  if (adresses.some((a) => a.url === url)) return ideuh.notify("Cette adresse est déjà enregistrée", "info");
  const nom = champNom.value.trim() || new URL(url).hostname;
  adresses.push({ nom, url, emplacement: choixEmplacement.value });
  await ideuh.storage.set(ADRESSES, adresses);
  champNom.value = "";
  champUrl.value = "";
  await afficherListe();
});

async function retirerAdresse(index) {
  const adresses = await lire(ADRESSES, []);
  adresses.splice(index, 1);
  await ideuh.storage.set(ADRESSES, adresses);
  await afficherListe();
}

// Ouvre l'adresse à son emplacement préféré et retient la dernière page ouverte.
async function ouvrirAdresse(adresse) {
  const page = await ideuh.browser.open(adresse.url, { placement: adresse.emplacement, title: adresse.nom });
  await ideuh.storage.set(DERNIERE, { ...adresse, page });
}

// Commande « Page web : afficher / masquer » : agit sur la dernière page ouverte. Si elle a
// été fermée entre-temps, elle est rouverte à la place.
async function afficherMasquer() {
  const derniere = await lire(DERNIERE, null);
  if (!derniere) return ideuh.notify("Aucune page web ouverte depuis cette extension", "info");
  const ouvertes = await ideuh.browser.list();
  if (ouvertes.some((p) => p.id === derniere.page)) return ideuh.browser.toggle(derniere.page);
  await ouvrirAdresse(derniere);
}

ideuh.commands.register({
  id: "page-web.afficher-masquer",
  title: "Page web : afficher / masquer",
  run: () => afficherMasquer().catch(signaler),
});

// Commande « Page web : ouvrir… » : affiche le panneau pour choisir une adresse enregistrée.
ideuh.commands.register({
  id: "page-web.ouvrir",
  title: "Page web : ouvrir…",
  run: () => ideuh.panel.show(),
});

afficherListe().catch(signaler);
