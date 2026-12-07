import { openUrl } from "@tauri-apps/plugin-opener";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { MessageBlock } from "./MessageBlock";

afterEach(() => {
  cleanup();
});

describe("MessageBlock user markdown", () => {
  it("renders user messages as markdown", () => {
    const { container } = render(
      <MessageBlock
        message={{
          id: "user-markdown",
          role: "user",
          content: "**Check** this:\n\n- first\n- second",
          timestamp: new Date(),
        }}
        showActions={false}
      />
    );

    expect(container.querySelector('[data-streamdown="strong"]')?.textContent).toBe("Check");
    expect(container.querySelectorAll('[data-streamdown="list-item"]')).toHaveLength(2);
  });

  it("preserves single line breaks in user messages", () => {
    const { container } = render(
      <MessageBlock
        message={{
          id: "user-line-breaks",
          role: "user",
          content: "first line\nsecond line",
          timestamp: new Date(),
        }}
        showActions={false}
      />
    );

    expect(container.querySelector(".message-body-user br")).not.toBeNull();
  });

  it("does not repair unclosed markdown in finished user messages", () => {
    const { container } = render(
      <MessageBlock
        message={{
          id: "user-unclosed-markdown",
          role: "user",
          content: "This is *not closed",
          timestamp: new Date(),
        }}
        showActions={false}
      />
    );

    expect(container.querySelector(".message-body-user")?.textContent).toBe("This is *not closed");
    expect(container.querySelector("em")).toBeNull();
  });
});

describe("MessageBlock external links", () => {
  it("opens confirmed links through Tauri's opener", async () => {
    render(
      <MessageBlock
        message={{
          id: "standalone",
          role: "agent",
          content: "[Read docs](https://example.com/docs)",
          timestamp: new Date(),
        }}
      />
    );

    fireEvent.click(screen.getByRole("button", { name: "Read docs" }));
    expect(openUrl).not.toHaveBeenCalled();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Open link" })));
    expect(openUrl).toHaveBeenCalledWith("https://example.com/docs");
  });
});
