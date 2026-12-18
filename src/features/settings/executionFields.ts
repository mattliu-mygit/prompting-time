import type { SettingField } from "solid-ditto";
import type { ExecutionJob, ExecutionProductSettings, ExecutionSettings } from "../../bridge/types";

/** The reserved name for a product's own code path: the job runs on this Mac. */
export const LOCAL = "local";

/**
 * The Settings screen's fields for where agent work runs, for `searchSettingFields` and the form: a
 * group per product, titled with its title, holding a choice per job and a text field per setting
 * it declares. A job's options are `local` and each installed provider's name, plus the job's
 * current provider when it isn't installed. Each field's path is the product's table, then the
 * job's or setting's key, as in eevee's config.
 */
export function executionFields(settings: ExecutionSettings): SettingField[] {
  const installed = settings.providers.filter((provider) => provider.installed).map((provider) => provider.name);
  return settings.products.map((product) => ({
    kind: "group",
    path: [product.section],
    title: product.title,
    description: null,
    fields: [
      ...product.jobs.map((job): SettingField => ({
        kind: "choice",
        path: [product.section, job.key],
        title: job.label,
        description: jobNote(job, settings),
        options: jobOptions(job, installed),
      })),
      ...product.settings.map((setting): SettingField => ({
        kind: "text",
        path: [product.section, setting.key],
        title: setting.label,
        description: null,
      })),
    ],
  }));
}

function jobOptions(job: ExecutionJob, installed: readonly string[]): string[] {
  if (!job.editable) return [LOCAL];
  const current = job.provider !== null && job.provider !== LOCAL && !installed.includes(job.provider) ? [job.provider] : [];
  return [LOCAL, ...installed, ...current];
}

/** What the screen says under a job: that it runs only on this Mac for now, or that its provider is gone. */
function jobNote(job: ExecutionJob, settings: ExecutionSettings): string | null {
  if (!job.editable) return "Local only for now";
  const provider = job.provider === null ? undefined : settings.providers.find((item) => item.name === job.provider);
  return provider && !provider.installed ? `${provider.name} is not installed. Install it, or choose where these run.` : null;
}

/** The job a field's path names, if it names one. */
export function jobAt(settings: ExecutionSettings, path: readonly string[]): { product: ExecutionProductSettings; job: ExecutionJob } | null {
  const product = settings.products.find((item) => item.section === path[0]);
  const job = product?.jobs.find((item) => item.key === path[1]);
  return product && job ? { product, job } : null;
}
