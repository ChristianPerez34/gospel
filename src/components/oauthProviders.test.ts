import { describe, expect, it } from "vitest";
import { oauthCopy, oauthProviderIds } from "./oauthProviders";
import type { ProviderConfig } from "./ProviderSelector";

function provider(id: ProviderConfig["id"], authType: ProviderConfig["authType"]): ProviderConfig {
  return {
    id,
    name: id,
    authType,
    credentialed: false,
    visible: true,
    modelFetchStatus: "not_credentialed",
    modelCount: 0,
    apiKey: "",
    enabled: true,
    status: "idle",
    testMessage: "",
    isOAuth: authType === "oauth",
  };
}

describe("oauthProviderIds", () => {
  it("lists Credentialed Provider OAuth rows from backend auth type", () => {
    expect(
      oauthProviderIds([
        provider("openai", "api_key"),
        provider("chatgpt", "oauth"),
        provider("github_copilot", "oauth"),
        provider("anthropic", "api_key"),
      ])
    ).toEqual(["chatgpt", "github_copilot"]);
  });

  it("does not invent OAuth providers that the availability snapshot omitted", () => {
    expect(oauthProviderIds([provider("openai", "api_key")])).toEqual([]);
  });

  it("lists a table-driven OAuth id from the availability snapshot", () => {
    expect(
      oauthProviderIds([
        provider("openai", "api_key"),
        provider("chatgpt", "oauth"),
        provider("github_copilot", "oauth"),
        provider("new_oauth", "oauth"),
      ])
    ).toEqual(["chatgpt", "github_copilot", "new_oauth"]);
  });
});

describe("oauthCopy", () => {
  it("uses ChatGPT metadata for chatgpt", () => {
    expect(oauthCopy(provider("chatgpt", "oauth"))).toEqual({
      prompt: "Sign in with your ChatGPT Plus/Pro account",
      button: "Sign in with OpenAI",
      connecting: "Connecting...",
    });
  });

  it("keeps GitHub Copilot-specific copy", () => {
    expect(oauthCopy(provider("github_copilot", "oauth"))).toEqual({
      prompt: "Sign in with the GitHub account that has Copilot access",
      button: "Sign in with GitHub",
      connecting: "Connecting to GitHub...",
    });
  });

  it("uses Grok metadata for grok", () => {
    expect(oauthCopy(provider("grok", "oauth"))).toEqual({
      prompt: "Sign in with your SuperGrok or X Premium+ account",
      button: "Sign in with Grok",
      connecting: "Connecting to Grok...",
    });
  });

  it("uses Factory Droid ACP metadata for factory_droid", () => {
    expect(oauthCopy(provider("factory_droid", "oauth"))).toEqual({
      prompt: "Sign in with your Factory Droid account (Pro/Plus/Max) via ACP",
      button: "Sign in with Factory",
      connecting: "Connecting to Factory Droid...",
    });
  });

  it("uses Devin ACP metadata for devin", () => {
    expect(oauthCopy(provider("devin", "oauth"))).toEqual({
      prompt: "Sign in with your Devin account via the Devin CLI",
      button: "Sign in with Devin",
      connecting: "Connecting to Devin...",
    });
  });

  it("uses Antigravity CLI ACP metadata for antigravity", () => {
    expect(oauthCopy(provider("antigravity", "oauth"))).toEqual({
      prompt:
        "Sign in with your Google account to use your Gemini subscription via Antigravity CLI",
      button: "Sign in with Google",
      connecting: "Connecting to Antigravity CLI...",
    });
  });

  it("uses provider-neutral copy for unrecognized OAuth ids", () => {
    expect(oauthCopy(provider("new_oauth", "oauth"))).toEqual({
      prompt: "Sign in to continue",
      button: "Sign in",
      connecting: "Connecting...",
    });
  });
});
