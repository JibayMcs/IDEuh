import { describe, expect, it } from "vitest";
import { DOTENV_COMMON_KEYS, dotenvKeys, isDotenvFile } from "./dotenv";

describe("fichiers d'environnement", () => {
  it("reconnaît .env, .env.* et *.env", () => {
    for (const name of [".env", ".env.local", ".env.example", ".env.production", "prod.env", ".ENV.Local"]) {
      expect(isDotenvFile(name), name).toBe(true);
    }
  });

  it("ignore les noms qui ne sont pas des fichiers d'environnement", () => {
    for (const name of ["env", "environment.ts", ".envrc", "vite-env.d.ts", "config.json", "dotenv.ts", "env.md"]) {
      expect(isDotenvFile(name), name).toBe(false);
    }
  });

  it("laisse aux langages connus les .env.* qui en portent l'extension", () => {
    for (const name of [".env.d.ts", ".env.json", ".env.yaml", ".env.md", ".env.Config.TS"]) {
      expect(isDotenvFile(name), name).toBe(false);
    }
  });

  it("extrait les clés des affectations, avec export, sans doublon", () => {
    const content = [
      "# APP_NAME=commenté",
      "APP_NAME=IDEuh",
      "export DB_HOST=localhost",
      "  DB_PORT = 5432",
      'DB_PASSWORD="a=b"',
      "APP_NAME=autre",
      "",
      "pas une clé",
      "1INVALIDE=x",
    ].join("\n");
    expect(dotenvKeys(content)).toEqual(["APP_NAME", "DB_HOST", "DB_PORT", "DB_PASSWORD"]);
  });

  it("accepte les fins de ligne Windows", () => {
    expect(dotenvKeys("A=1\r\nB=2\r\n")).toEqual(["A", "B"]);
  });

  it("propose les clés courantes attendues", () => {
    for (const key of ["APP_KEY", "DB_CONNECTION", "NODE_ENV", "PORT", "DATABASE_URL"]) {
      expect(DOTENV_COMMON_KEYS).toContain(key);
    }
  });
});
