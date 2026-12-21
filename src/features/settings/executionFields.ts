import type { SettingField } from "solid-ditto";
import type { ExecutionJob, ExecutionProductSettings, ExecutionSettings } from "../../bridge/types";

/** The reserved name for a product's own code path: the job runs on this Mac. */
export const LOCAL = "local";

/** The path of the top-level `default`: where a job runs when neither it nor its product names a provider. */
const DEFAULT_PATH = ["default"];

/** Whether a field's path is the top-level `default`, which no product's table can be. */
export function isDefaultField(path: readonly string[]): boolean {
  return path.length === 1 && path[0] === DEFAULT_PATH[0];
}

/** Whether a field's path is a product's own `default`, which no job or setting can be named. */
export function isProductDefaultField(path: readonly string[]): boolean {
  return path.length === 2 && path[1] === DEFAULT_PATH[0];
}

/**
 * The Settings screen's fields for where agent work runs, for `searchSettingFields` and the form:
 * first the top-level default, then a group per product, titled with its title, holding its own
 * default when it has a job that can change, then a choice per job and a text field per setting it
 * declares. A product that shares another's table has no group: its jobs are that one's. A choice's options are `local` and each usable
 * provider's name, installed or set up in the config file, plus the current one when it isn't
 * usable. Each field's path is the product's table, then the job's or setting's key, as in eevee's
 * config; the default's is `default`.
 */
export function executionFields(settings: ExecutionSettings): SettingField[] {
  const usable = settings.providers.filter((provider) => provider.installed || provider.configured).map((provider) => provider.name);
  const fallback: SettingField = {
    kind: "choice",
    path: DEFAULT_PATH,
    title: "Where jobs run by default",
    description: "Jobs set to Default run here, unless their product names its own.",
    options: withCurrent(settings.default, usable),
  };
  return [fallback, ...settings.products.filter((product) => product.sharesWith === null).map((product): SettingField => ({
    kind: "group",
    path: [product.section],
    title: product.title,
    description: null,
    fields: [
      ...(product.jobs.some((job) => job.editable)
        ? [{
            kind: "choice",
            path: [product.section, DEFAULT_PATH[0]!],
            title: `Default for ${product.title}`,
            description: null,
            options: withCurrent(product.default, usable),
          } satisfies SettingField]
        : []),
      ...product.jobs.map((job): SettingField => ({
        kind: "choice",
        path: [product.section, job.key],
        title: job.label,
        description: jobNote(job, settings),
        options: job.editable ? withCurrent(job.provider, usable) : [LOCAL],
      })),
      ...product.settings.map((setting): SettingField => ({
        kind: "text",
        path: [product.section, setting.key],
        title: setting.label,
        description: null,
      })),
    ],
  }))];
}

/** `local` and the usable providers, then `current` when it names a provider that isn't usable. */
function withCurrent(current: string | null, usable: readonly string[]): string[] {
  const kept = current !== null && current !== LOCAL && !usable.includes(current) ? [current] : [];
  return [LOCAL, ...usable, ...kept];
}

/** What the screen says under a job: that it runs only on this Mac for now, or that its provider is gone. */
function jobNote(job: ExecutionJob, settings: ExecutionSettings): string | null {
  if (!job.editable) return "Local only for now";
  const provider = job.provider === null ? undefined : settings.providers.find((item) => item.name === job.provider);
  return provider && !provider.installed && !provider.configured ? `${provider.name} is not installed. Install it, or choose where these run.` : null;
}

/** The job a field's path names, if it names one. */
export function jobAt(settings: ExecutionSettings, path: readonly string[]): { product: ExecutionProductSettings; job: ExecutionJob } | null {
  const product = settings.products.find((item) => item.section === path[0]);
  const job = product?.jobs.find((item) => item.key === path[1]);
  return product && job ? { product, job } : null;
}

/**
 * Whether any of the jobs of the plugin titled `title` runs on a provider rather than locally: by
 * its own provider, else its product's default, else the top-level default. A plugin that shares
 * another's table has that one's jobs; a job that runs only locally for now never counts.
 */
export function runsOnProvider(settings: ExecutionSettings, title: string): boolean {
  const product = settings.products.find((item) => item.title === title);
  const owner = product?.sharesWith ? settings.products.find((item) => item.title === product.sharesWith) : product;
  return owner?.jobs.some((job) => job.editable && (job.provider ?? owner.default ?? settings.default ?? LOCAL) !== LOCAL) ?? false;
}
