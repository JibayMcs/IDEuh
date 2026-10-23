// Extension « Page web » : mémorise des adresses et les ouvre en onglet global (en haut de la
// fenêtre, quel que soit le projet), en onglet de l'éditeur ou dans le panneau latéral. Une
// page ouverte peut changer d'emplacement sans être rechargée (ideuh.browser.move). Les
// adresses sont gardées par l'IDE (ideuh.storage), pas dans l'iframe.

const ADRESSES = "adresses";
const DERNIERE = "derniere";
const EMPLACEMENTS = { window: "Onglet global", tab: "Onglet de l'éditeur", panel: "Panneau latéral" };

// Mise en forme du panneau (les variables de thème viennent de l'IDE).
const style = document.createElement("style");
style.textContent = `
  h3 { margin: 4px 0 8px; font-size: 13px; }
  form { display: grid; gap: 4px; margin-bottom: 12px; }
  input, select { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--border-soft); border-radius: 4px; padding: 3px 6px; min-width: 0; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 5px 0; border-bottom: 1px solid var(--border-soft); }
  .info { flex: 1 1 100%; min-width: 0; }
  .nom { font-weight: 600; }
  .detail { color: var(--text-dim); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .vide { color: var(--text-dim); }
`;
document.head.append(style);

const titre = document.createElement("h3");
titre.textContent = "Pages web";

function choixEmplacement(valeur) {
  const select = document.createElement("select");
  for (const [cle, libelle] of Object.entries(EMPLACEMENTS)) {
    select.append(Object.assign(document.createElement("option"), { value: cle, textContent: libelle }));
  }
  select.value = valeur;
  return select;
}

// Formulaire d'ajout.
const form = document.createElement("form");
const champNom = Object.assign(document.createElement("input"), { placeholder: "Nom" });
const champUrl = Object.assign(document.createElement("input"), {
  type: "url",
  placeholder: "https://exemple.fr",
  required: true,
});
const champEmplacement = choixEmplacement("window");
const boutonAjouter = Object.assign(document.createElement("button"), { type: "submit", textContent: "Ajouter" });
form.append(champNom, champUrl, champEmplacement, boutonAjouter);

const liste = document.createElement("ul");
document.body.replaceChildren(titre, form, liste);

const lire = async (cle, defaut) => (await ideuh.storage.get(cle)) ?? defaut;

// Toutes les lectures-modifications-écritures du stockage passent par cette file, une à la
// fois : deux actions rapprochées (double clic, ajout puis retrait) ne se lisent plus avant
// que la précédente ait écrit. Pendant ce temps, les boutons et listes sont désactivés.
let file = Promise.resolve();
let operations = 0;
function enSerie(tache) {
  operations += 1;
  majBoutons();
  const resultat = file.then(tache);
  file = resultat.catch(() => {});
  return resultat.finally(() => {
    operations -= 1;
    majBoutons();
  });
}

function majBoutons() {
  for (const el of document.querySelectorAll("button, li select")) el.disabled = operations > 0;
}

// Page ouverte pour une adresse, si elle l'est encore (son identifiant est stable : il reste
// valable après un redémarrage d'IDEuh, qui rouvre les pages).
async function pageOuverte(adresse) {
  const ouvertes = await ideuh.browser.list();
  return adresse.page && ouvertes.some((p) => p.id === adresse.page) ? adresse.page : null;
}

function ligne(adresse) {
  const li = document.createElement("li");
  const info = document.createElement("div");
  info.className = "info";
  const nom = Object.assign(document.createElement("div"), { className: "nom", textContent: adresse.nom });
  const detail = Object.assign(document.createElement("div"), { className: "detail", textContent: adresse.url });
  info.append(nom, detail);
  // Emplacement préféré ; si la page est ouverte, elle y est déplacée sans être rechargée.
  const emplacement = choixEmplacement(adresse.emplacement);
  emplacement.title = "Emplacement (déplace la page si elle est ouverte)";
  emplacement.addEventListener("change", () =>
    enSerie(() => changerEmplacement(adresse, emplacement.value)).catch(signaler),
  );
  const ouvrir = Object.assign(document.createElement("button"), { textContent: "Ouvrir" });
  ouvrir.addEventListener("click", () => enSerie(() => ouvrirAdresse(adresse)).catch(signaler));
  const retirer = Object.assign(document.createElement("button"), { textContent: "Retirer" });
  retirer.addEventListener("click", () => enSerie(() => retirerAdresse(adresse)).catch(signaler));
  li.append(info, emplacement, ouvrir, retirer);
  return li;
}

// Lecture seule : à appeler depuis une tâche de la file (ou seule, au démarrage).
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
  majBoutons();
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
  const nom = champNom.value.trim() || new URL(url).hostname;
  const emplacement = champEmplacement.value;
  enSerie(async () => {
    const adresses = await lire(ADRESSES, []);
    if (adresses.some((a) => a.url === url)) return ideuh.notify("Cette adresse est déjà enregistrée", "info");
    adresses.push({ nom, url, emplacement });
    await ideuh.storage.set(ADRESSES, adresses);
    champNom.value = "";
    champUrl.value = "";
    await afficherListe();
  }).catch(signaler);
});

// Met à jour l'adresse enregistrée retrouvée par son URL (et non par sa position dans la liste,
// qui peut avoir changé depuis le rendu). `modifier` reçoit l'adresse ; faux : rien n'a changé.
async function modifierAdresse(adresse, modifier) {
  const adresses = await lire(ADRESSES, []);
  const index = adresses.findIndex((a) => a.url === adresse.url);
  if (index < 0) {
    ideuh.notify("Cette adresse n'est plus enregistrée", "info");
  } else if (modifier(adresses, index) !== false) {
    await ideuh.storage.set(ADRESSES, adresses);
  }
  await afficherListe();
}

// Retire l'adresse ; sa page, si elle est ouverte, est fermée aussi.
async function retirerAdresse(adresse) {
  const page = await pageOuverte(adresse);
  if (page) await ideuh.browser.close(page);
  await modifierAdresse(adresse, (adresses, i) => void adresses.splice(i, 1));
  // La commande « afficher / masquer » ne doit pas rouvrir une adresse retirée.
  const derniere = await lire(DERNIERE, null);
  if (derniere?.url === adresse.url) await ideuh.storage.set(DERNIERE, null);
}

// Nouvel emplacement préféré ; la page ouverte y est déplacée (même vue, même session).
async function changerEmplacement(adresse, emplacement) {
  const page = await pageOuverte(adresse);
  if (page) await ideuh.browser.move(page, emplacement);
  await modifierAdresse(adresse, (adresses, i) => {
    adresses[i] = { ...adresses[i], emplacement };
  });
}

// Ouvre l'adresse à son emplacement préféré (ou l'affiche si elle est déjà ouverte) et
// retient la page. À appeler depuis la file (enSerie) : écrit dans le stockage.
async function ouvrirAdresse(adresse) {
  const ouverte = await pageOuverte(adresse);
  if (ouverte) {
    await ideuh.browser.move(ouverte, adresse.emplacement);
    await ideuh.storage.set(DERNIERE, { ...adresse, page: ouverte });
    return;
  }
  const page = await ideuh.browser.open(adresse.url, { placement: adresse.emplacement, title: adresse.nom });
  await ideuh.storage.set(DERNIERE, { ...adresse, page });
  await modifierAdresse(adresse, (adresses, i) => {
    adresses[i] = { ...adresses[i], page };
  });
}

// Commande « Page web : afficher / masquer » : agit sur la dernière page ouverte. Si elle a
// été fermée entre-temps, elle est rouverte à la place.
async function afficherMasquer() {
  const derniere = await lire(DERNIERE, null);
  if (!derniere) return ideuh.notify("Aucune page web ouverte depuis cette extension", "info");
  const page = await pageOuverte(derniere);
  if (page) return ideuh.browser.toggle(page);
  // Fermée entre-temps : rouverte seulement si l'adresse est encore enregistrée.
  const adresse = (await lire(ADRESSES, [])).find((a) => a.url === derniere.url);
  if (!adresse) return ideuh.notify("Cette adresse n'est plus enregistrée", "info");
  await ouvrirAdresse(adresse);
}

// Commandes « Page web : déplacer vers… » : la dernière page ouverte change d'emplacement.
async function deplacerDerniere(emplacement) {
  const derniere = await lire(DERNIERE, null);
  const page = derniere && (await pageOuverte(derniere));
  if (!page) return ideuh.notify("Aucune page web ouverte depuis cette extension", "info");
  await ideuh.browser.move(page, emplacement);
  await ideuh.storage.set(DERNIERE, { ...derniere, emplacement });
  // L'emplacement préféré de l'adresse suit : « Ouvrir » la ramène là où elle a été déplacée.
  await modifierAdresse(derniere, (adresses, i) => {
    adresses[i] = { ...adresses[i], emplacement };
  });
}

ideuh.commands.register({
  id: "page-web.afficher-masquer",
  title: "Page web : afficher / masquer",
  run: () => enSerie(afficherMasquer).catch(signaler),
});

for (const [emplacement, libelle] of Object.entries(EMPLACEMENTS)) {
  ideuh.commands.register({
    id: `page-web.deplacer-${emplacement}`,
    title: `Page web : déplacer vers ${libelle.toLowerCase()}`,
    run: () => enSerie(() => deplacerDerniere(emplacement)).catch(signaler),
  });
}

// Commande « Page web : ouvrir… » : affiche le panneau pour choisir une adresse enregistrée.
ideuh.commands.register({
  id: "page-web.ouvrir",
  title: "Page web : ouvrir…",
  run: () => ideuh.panel.show(),
});

enSerie(afficherListe).catch(signaler);
