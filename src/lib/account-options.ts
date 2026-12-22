import type { AccountInfo, AccountItem } from "./db";
import { invoke } from "./invoker";

export type AccountOption = Pick<AccountItem, "uid" | "name">;

/** Keep full account rows out of upload and danmaku selector state. */
export async function loadBilibiliAccountOptions(): Promise<AccountOption[]> {
  const { accounts } = await invoke<AccountInfo>("get_accounts");
  return accounts
    .filter((account) => account.platform === "bilibili")
    .map(({ uid, name }) => ({ uid: String(uid), name }));
}
