// The parts of Storybook's preview that Ponte uses.
new EventSource("events");
const props = {
  title: { type: { name: "string" } },
  isFocused: { type: { name: "boolean" } },
  size: { type: { name: "enum", value: ["sm", "lg"] }, options: ["sm", "lg"] },
  onPress: { type: { name: "function" } },
  // Storybook does not say that these are the names of the other component.
  iconName: { type: { name: "string" } },
};
const icon = { name: { type: { name: "string" }, options: ["back", "check"] } };
const own = { title: "Example", isFocused: false, onPress: () => {} };
const stories = {
  "components-button--default": { initialArgs: own, argTypes: props, moduleExport: {} },
  "components-button--broken": { initialArgs: own, argTypes: props, moduleExport: { render() {} } },
  "components-button--dot": { initialArgs: own, argTypes: props, moduleExport: { render() {} } },
  "components-button--moving": { initialArgs: own, argTypes: props, moduleExport: { render() {} } },
  "components-icon--default": { initialArgs: { name: "back" }, argTypes: icon, moduleExport: {} },
};

const listeners = {};
const root = document.querySelector("#storybook-root");
const id = new URLSearchParams(location.search).get("id");
const preview = { currentRender: { id, phase: "loading" } };

function render(args) {
  if (id.endsWith("--broken") && args.title === "Example") {
    document.body.className = "sb-show-errordisplay";
    document.querySelector("#error-message").innerText = "broken on purpose\nat Button";
    return "storyThrewException";
  }
  document.body.className = "sb-show-main";
  const button = document.createElement("button");
  button.textContent = args.title;
  button.classList.toggle("focus", args.isFocused);
  button.classList.toggle("moving", id.endsWith("--moving"));
  if (args.size === "lg") button.style.height = "4rem";
  if (id.endsWith("--dot")) button.innerHTML = "<span class=dot></span>";
  root.replaceChildren(button);
  return "storyRendered";
}

preview.loadStory = async ({ storyId }) => {
  if (!stories[storyId]) throw new Error(`cannot load ${storyId}`);
  return { ...stories[storyId], parameters: { __isArgsStory: true } };
};
window.__STORYBOOK_PREVIEW__ = preview;
window.__STORYBOOK_ADDONS_CHANNEL__ = {
  once: (event, listener) => (listeners[event] = listener),
  emit: (_, { updatedArgs }) => {
    const event = render({ ...own, ...updatedArgs });
    setTimeout(() => listeners[event]?.(), 20);
  },
};
setTimeout(() => {
  if (!id) {
    document.body.className = "sb-show-nopreview";
    return;
  }
  render(own);
  const moving = id.endsWith("--moving");
  // A demonstration that would make the button higher before the story is ready.
  if (moving) setInterval(() => (root.firstChild.style.height = "90px"), 1000);
  setTimeout(() => (preview.currentRender.phase = "finished"), moving ? 1300 : 0);
}, 100);
