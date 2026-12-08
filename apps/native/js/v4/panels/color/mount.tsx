import { createRoot } from "../../src";
import type { BuiltinEnv, Mounted } from "../../src/builtin";
import { ColorModel } from "./model";
import { ColorPanel } from "./panel";

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const { native, platform, host, transport, rootOptions, report } = env;
  const model = new ColorModel(host, {
    contextMenu: (items) => platform("contextMenu", items),
    report,
  });
  const root = createRoot(transport, report, rootOptions);
  const command = (name: string) => {
    void platform("command", { name, args: [] }).catch(report);
  };
  try {
    await model.start("color");
    const capabilities = native("color.capabilities") as
      | { fileGrades?: boolean }
      | undefined;
    await root.render(
      <ColorPanel
        controller={model}
        command={command}
        fileGrades={capabilities?.fileGrades !== false}
      />,
    );
  } catch (error) {
    await root.dispose();
    await model.dispose();
    throw error;
  }
  return {
    root,
    settle: () => model.settled(),
    async dispose() {
      await root.dispose();
      await model.dispose();
    },
  };
}
