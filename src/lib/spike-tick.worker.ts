// A timer that WebKit does not slow down when nobody can see the page
// (docs/spike-macos.md). On `spike/macos`, which is not merged.
setInterval(() => postMessage(0), 4);
