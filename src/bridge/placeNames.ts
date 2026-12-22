import type { RemoteRepo } from "./types";

/** A cloud task's repo, and its branch when one is named, such as "example-org/widgets on release". */
export const repoName = ({ repository, gitRef }: RemoteRepo) => (gitRef ? `${repository} on ${gitRef}` : repository);

/** Where a chat works as a list shows it: its repo, or its folder's name; null for neither. */
export function placeName(chat: { projectRoot: string | null; remote: RemoteRepo | null }): string | null {
  if (chat.remote) return repoName(chat.remote);
  return chat.projectRoot && (chat.projectRoot.split(/[\\/]/).filter(Boolean).at(-1) ?? chat.projectRoot);
}
