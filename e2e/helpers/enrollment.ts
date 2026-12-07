import { $, browser, expect } from "@wdio/globals";
import type { CoreApi, EnrollmentFixture } from "./coreApi.js";
import { submitTotpCode } from "./mfa.js";
import { switchToFullView } from "./windows.js";

export const password = "E2eTestPassword123!";

const clickNext = async () => {
	const next = $(".enroll-controls .right button");
	await next.waitForClickable();
	await next.click();
};

export const submitAddInstanceForm = async (
	url: string,
	token: string,
	name?: string,
) => {
	await switchToFullView();
	const addCard = $("#add-page-view button");
	await addCard.waitForClickable();
	await addCard.click();
	const view = $("#add-instance-view");
	await expect(view).toBeDisplayed();
	await view.$('[data-testid="field-url"]').setValue(url);
	await view.$('[data-testid="field-token"]').setValue(token);
	if (name) {
		const nameField = view.$('[data-testid="field-name"]');
		await nameField.click();
		await browser.keys(["Control", "a"]);
		await browser.keys("Backspace");
		await nameField.setValue(name);
	}
	const submit = view.$("button=Add Instance");
	await submit.waitForClickable();
	await submit.click();
};

export const addInstance = async (fixture: EnrollmentFixture) => {
	await submitAddInstanceForm(fixture.enrollmentUrl, fixture.enrollmentToken);
	await expect($("#welcome-step")).toBeDisplayed();
};

export const setPassword = async () => {
	await clickNext();
	await expect($("#password-step")).toBeDisplayed();
	await $('[data-testid="field-password"]').setValue(password);
	await $('[data-testid="field-repeat"]').setValue(password);
	await clickNext();
};

export const selectTotpIfNeeded = async () => {
	if (
		await $("#mfa-choice-step")
			.isDisplayed()
			.catch(() => false)
	) {
		await clickNext();
	}
};

export const configureTotp = async (): Promise<string> => {
	await expect($("#mfa-configuration-step")).toBeDisplayed();
	const secretField = $("#mfa-configuration-step .copy-field .track p");
	await secretField.waitForExist();
	const secret =
		((await secretField.getProperty("textContent")) as string | null)?.trim() ??
		"";
	await submitTotpCode(secret, "#mfa-configuration-step", clickNext, () =>
		$("#recovery-codes-step")
			.isDisplayed()
			.catch(() => false),
	);
	await $("#recovery-codes-step .checkbox").click();
	const complete = $("#recovery-codes-step").$("button=Complete");
	await complete.waitForClickable();
	await complete.click();
	return secret;
};

export const finishEnrollment = async () => {
	await expect($("#finish-step")).toBeDisplayed();
	await $("#finish-step").$("button=Got it").click();
	await expect($("#overview-page")).toBeDisplayed();
};

export const submitUpdateInstanceForm = async (token: string) => {
	const actions = $(".overview-header-actions");
	await actions.waitForClickable();
	await actions.click();
	const refresh = $(".menu-item*=Refresh configuration");
	await refresh.waitForClickable();
	await refresh.click();
	const modal = $("#update-instance-modal");
	await modal.waitForDisplayed();
	if (token) {
		await modal.$('[data-testid="field-token"]').setValue(token);
	}
	const update = modal.$("button=Update");
	await update.waitForClickable();
	await update.click();
};

export const refreshInstanceConfiguration = async (token: string) => {
	await submitUpdateInstanceForm(token);
	await $("#update-instance-modal").waitForDisplayed({ reverse: true });
};

export const enrollWithTotp = async (
	core: CoreApi,
	fixture: EnrollmentFixture,
) => {
	await addInstance(fixture);
	await setPassword();
	await selectTotpIfNeeded();
	const secret = await configureTotp();
	await finishEnrollment();
	await refreshInstanceConfiguration(
		await core.startDesktopConfiguration(fixture.username),
	);
	return secret;
};
