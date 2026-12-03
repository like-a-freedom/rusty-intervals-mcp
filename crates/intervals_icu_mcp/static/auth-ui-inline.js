
document.addEventListener("DOMContentLoaded", () => {
  // The message lives in the session, not the URL, so there is nothing to
  // scrub here. It auto-dismisses; a refresh renders a clean page.
  const banner = document.querySelector(".flash-banner");
  if (banner) {
    setTimeout(() => {
      banner.classList.add("dismissing");
      setTimeout(() => banner.remove(), 400);
    }, 8000);
  }

  // Irreversible actions confirm before the request leaves the browser.
  // `data-confirmed` guards against a second submit re-prompting.
  document.querySelectorAll("form[data-confirm]").forEach((form) => {
    form.addEventListener("submit", (event) => {
      if (form.dataset.confirmed === "1") return;
      event.preventDefault();
      if (window.confirm(form.dataset.confirm)) {
        form.dataset.confirmed = "1";
        form.submit();
      }
    });
  });

  document.querySelectorAll("[data-clipboard]").forEach((btn) => {
    const announce = (msg) => {
      const live = document.getElementById("copy-status");
      if (live) live.textContent = msg;
    };
    btn.addEventListener("click", async () => {
      const value = btn.dataset.clipboard;
      // `navigator.clipboard` is undefined outside a secure context, and
      // accessing it there throws synchronously — which a trailing .catch()
      // cannot intercept. Guard the access itself.
      try {
        if (navigator.clipboard && window.isSecureContext) {
          await navigator.clipboard.writeText(value);
        } else {
          const field = document.getElementById("generated-token");
          if (!field) throw new Error("no fallback field");
          field.focus();
          field.select();
          field.setSelectionRange(0, value.length);
        }
        announce(btn.dataset.copied || "Copied");
        btn.classList.add("copied");
      } catch (_) {
        announce("Copy failed — select the token and copy manually");
      }
    });
  });
});
