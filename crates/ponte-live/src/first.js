// Runs before the scripts of a story, so that a picture always shows the same moment.
(() => {
  // Nobody could answer these, and the page would wait for an answer.
  window.alert = window.print = () => {};
  window.confirm = () => false;
  window.prompt = () => null;

  let frozen = false;
  const { setTimeout, setInterval, requestAnimationFrame } = window;
  const hold = (f) =>
    typeof f === "function" ? function (...args) { if (!frozen) return f.apply(this, args); } : f;
  window.setTimeout = (f, ms, ...args) => setTimeout(hold(f), ms, ...args);
  // A slow interval is a demonstration, such as a story that switches its state.
  window.setInterval = (f, ms, ...args) => setInterval(ms >= 1000 ? () => {} : hold(f), ms, ...args);
  window.requestAnimationFrame = (f) => requestAnimationFrame(hold(f));

  // Development servers tell their pages about every saved file.
  let saves = 0;
  const listen = (Socket) => class extends Socket {
    constructor(...args) {
      super(...args);
      this.addEventListener("message", ({ data }) => {
        try {
          const { type, action } = JSON.parse(data);
          const saved = ["update", "full-reload", "prune", "storyIndexInvalidated"].includes(type);
          if (saved || action === "built") saves += 1;
        } catch {}
      });
    }
  };
  window.WebSocket = listen(window.WebSocket);
  window.EventSource = listen(window.EventSource);
  // Differs after every change of the code. The page itself may have been loaded again.
  const version = () => `${performance.timeOrigin} ${saves}`;

  const wait = (ms) => new Promise((done) => setTimeout(done, ms));
  const frame = () => new Promise((done) => requestAnimationFrame(done));
  const root = () => document.querySelector("#storybook-root") ?? document.querySelector("#root");

  // null while the story is still being prepared, "" once it is shown, or what went wrong.
  const problem = () => {
    const page = document.body?.classList;
    if (page?.contains("sb-show-errordisplay")) {
      const text = document.querySelector("#error-message")?.innerText.trim();
      return text || "the story reports an error";
    }
    if (page?.contains("sb-show-nopreview")) return "there is no such story";
    const phase = window.__STORYBOOK_PREVIEW__?.currentRender?.phase;
    const ready = phase
      ? ["completed", "afterEach", "finished"].includes(phase)
      : page?.contains("sb-show-main") && root()?.childElementCount > 0;
    return ready ? "" : null;
  };

  // Whether the problem is an error in the story.
  const hasFailed = () => document.body.classList.contains("sb-show-errordisplay");

  // A type as the code writes it. Of a union, Storybook knows what its members stand for: `null` or a
  // `ReactNode` that has another name in the code.
  const typeText = (type) => {
    const members = type?.name === "union" && Array.isArray(type.value) ? type.value : [];
    if (!members.length || members.some((m) => m.value === "literal")) {
      return [type?.raw, type?.value].find((text) => typeof text === "string");
    }
    return members.map((m) => typeText(m) ?? m.name).join(" | ");
  };

  // The values that a type allows, if it is a choice. It still is one if it may also be empty.
  const choices = (type) => {
    if (type?.name !== "union" || !Array.isArray(type.value)) return type?.value;
    const members = type.value.filter((m) => !["null", "undefined"].includes(m.value));
    if (members.every((m) => m.name === "enum")) return members.flatMap((m) => m.value);
    if (!members.every((m) => m.value === "literal")) return [];
    // It leaves out which text a member is.
    const texts = type.raw?.match(/"[^"\\]*"|'[^'\\]*'|-?\b\d+(\.\d+)?\b|\b(true|false)\b/g) ?? [];
    if (texts.length !== members.length) return [];
    return texts.map((text) => (/^["']/.test(text) ? text.slice(1, -1) : JSON.parse(text)));
  };

  // Loads the stories that were not asked for before, and gives those that have loaded since the
  // last call. One that never loads does not hold up the others.
  const asked = new Set();
  const loaded = [];
  const details = (ids) => {
    const preview = window.__STORYBOOK_PREVIEW__;
    const store = [preview, preview?.storyStoreValue, preview?.storyStore].find((s) => s?.loadStory);
    if (!store) return null;
    const plain = (v) => ["string", "number", "boolean"].includes(typeof v);
    const load = async (id) => {
      try {
        const story = await store.loadStory({ storyId: id });
        const props = {};
        for (const [name, type] of Object.entries(story.argTypes ?? {})) {
          const options = type.options ?? choices(type.type);
          const own = story.initialArgs?.[name];
          // Storybook does not pass on what `IconProps["name"]` says.
          const written = story.component?.__docgenInfo?.props?.[name]?.tsType?.raw;
          props[name] = {
            kind: type.type?.name ?? "",
            options: Array.isArray(options) ? options.filter(plain) : [],
            default: type.table?.defaultValue?.summary?.toString(),
            source: [typeText(type.type), written, type.table?.type?.summary]
              .find((text) => typeof text === "string"),
            is_object: own != null && !plain(own),
          };
        }
        return {
          id,
          args: Object.fromEntries(Object.entries(story.initialArgs ?? {}).filter(([, v]) => plain(v))),
          props,
          own_render: typeof story.moduleExport?.render === "function",
          uses_args: story.parameters?.__isArgsStory !== false,
        };
      } catch (error) {
        return { id, error: String(error?.message ?? error) };
      }
    };
    for (const id of ids.filter((id) => !asked.has(id))) {
      asked.add(id);
      load(id).then((story) => loaded.push(story));
    }
    return loaded.splice(0);
  };

  const setProps = async (id, args) => {
    const channel = window.__STORYBOOK_ADDONS_CHANNEL__;
    if (!channel) return "this Storybook does not let its props be changed";
    const shown = new Promise((done) => {
      for (const event of ["storyRendered", "storyErrored", "storyThrewException"]) {
        channel.once(event, () => done(true));
      }
    });
    channel.emit("updateStoryArgs", { storyId: id, updatedArgs: args });
    if (!(await Promise.race([shown, wait(10000)]))) return "the story did not react to its props";
    return problem() ?? "the story did not finish";
  };

  // Everything that the story put on the page, without empty wrappers.
  const boxes = (element) => {
    const { left, top, width, height } = element.getBoundingClientRect();
    if (width > 0 && height > 0) return [[left, top, left + width, top + height]];
    return [...element.children].flatMap(boxes);
  };

  // The box around everything that the story shows, or null.
  const around = () => {
    const found = [...root().children].flatMap(boxes);
    if (!found.length) return null;
    const edge = (i, pick) => pick(...found.map((b) => b[i]));
    const [left, top] = [edge(0, Math.min), edge(1, Math.min)];
    return [left + scrollX, top + scrollY, edge(2, Math.max) - left, edge(3, Math.max) - top];
  };

  // How far a box is from the shape of another one. 0 is the same shape.
  const bend = (box, width, height) => Math.abs(Math.log((box[2] * height) / (box[3] * width)));

  // Whether an element may be in the picture. One without a size may get it when its image is there.
  const maybeShown = (margin) => {
    const shown = around();
    return (element) => {
      if (!shown) return true;
      const { left, top, width, height } = element.getBoundingClientRect();
      if (!width || !height) return true;
      const [x, y] = [left + scrollX - shown[0], top + scrollY - shown[1]];
      return x < shown[2] + margin && x + width > -margin && y < shown[3] + margin && y + height > -margin;
    };
  };

  // Pictures that the styles of some elements show. The page tells nothing about those itself.
  const backgrounds = (elements) => {
    const names = ["background-image", "border-image-source", "list-style-image", "mask-image"];
    const urls = new Set();
    for (const element of elements) {
      for (const part of [null, "::before", "::after"]) {
        const style = getComputedStyle(element, part);
        for (const name of names) {
          // One that starts with # is a part of the page.
          for (const [, url] of style.getPropertyValue(name).matchAll(/url\("([^"#](?:[^"\\]|\\.)*)"\)/g)) urls.add(url);
        }
      }
    }
    return [...urls].map((url) => {
      const image = new Image();
      image.src = url.replace(/\\(.)/g, "$1");
      return image;
    });
  };

  // Until nothing more is ready for a while. A server that never answers is not worth more, but
  // many images that come one after the other are.
  const ready = async (parts) => {
    const start = performance.now();
    let [left, last] = [parts.length, start];
    for (const part of parts) {
      part.catch(() => {}).then(() => {
        left -= 1;
        last = performance.now();
      });
    }
    const all = Promise.allSettled(parts);
    while (left && performance.now() < Math.min(last + 3000, start + 10000)) await Promise.race([all, wait(50)]);
  };

  // `width` is the one that the component gets. With a `height` too, a component that has the
  // shape of the two by itself keeps its own size: a round button would turn into an oval.
  const settle = async (width, height, margin) => {
    const style = document.createElement("style");
    style.textContent =
      "html, html body, html body.sb-show-main, html body #storybook-root, html body #root" +
      "{ background: transparent !important; transition: none !important }";
    document.head.append(style);
    const resize = (width) => {
      // The root may have padding of its own, which is not part of the component.
      const size = { width, "max-width": "none", flex: "none", "box-sizing": "content-box" };
      for (const [name, value] of Object.entries(size)) root().style.setProperty(name, value, "important");
    };
    if (width) resize(`${width}px`);
    await frame();
    const isWanted = maybeShown(margin);
    const images = [...document.images].filter((i) => i.getClientRects().length && isWanted(i));
    // One that waits until it is scrolled to would never load.
    for (const image of images) image.loading = "eager";
    images.push(...backgrounds([...document.body.querySelectorAll("*")].filter(isWanted)));
    await ready([document.fonts.ready, ...images.map((i) => i.decode())]);
    await frame();
    frozen = true;
    for (const animation of document.getAnimations()) {
      try {
        if (animation.effect?.getComputedTiming().endTime === Infinity) {
          animation.pause();
          animation.currentTime = 0;
        } else {
          animation.finish();
        }
      } catch {}
    }
    for (const svg of document.querySelectorAll("svg")) {
      svg.pauseAnimations?.();
      svg.setCurrentTime?.(0);
    }
    for (const video of document.querySelectorAll("video")) video.pause();
    await frame();
    await frame();
    const given = around();
    if (!given || !width || !height || bend(given, width, height) < 0.1) return given;
    resize("fit-content");
    await frame();
    const own = around();
    if (own && bend(own, width, height) < 0.03) return own;
    resize(`${width}px`);
    await frame();
    return around();
  };

  window.__ponte = { problem, hasFailed, details, setProps, settle, version };
})();
