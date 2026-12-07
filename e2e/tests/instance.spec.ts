import { $, expect } from "@wdio/globals";
import { resetInstances } from "../helpers/client.js";
import {
	type CoreApi,
	type EnrollmentFixture,
	loggedInCoreApi,
} from "../helpers/coreApi.js";
import {
	addInstance,
	finishEnrollment,
	setPassword,
	submitUpdateInstanceForm,
} from "../helpers/enrollment.js";
import { locationSpec, updateTestNetwork } from "../helpers/locationSpec.js";

const closeUpdateInstanceModal = async () => {
	const modal = $("#update-instance-modal");
	await modal.$("button=Cancel").click();
	await modal.waitForDisplayed({ reverse: true });
};

describe("instance", () => {
	let core: CoreApi;
	let fixture: EnrollmentFixture;

	beforeEach(async () => {
		core = await loggedInCoreApi();
		fixture = await core.createEnrollmentFixture();
		await addInstance(fixture);
		await setPassword();
		await finishEnrollment();
	});

	afterEach(async () => {
		await resetInstances();
		if (fixture.ephemeral) {
			await core.deleteUser(fixture.username);
		}
	});

	it("shows the add page after the last instance is deleted", async () => {
		const actions = $(".overview-header-actions");
		await actions.waitForClickable();
		await actions.click();
		const deleteItem = $(".menu-item*=Delete instance");
		await deleteItem.waitForClickable();
		await deleteItem.click();
		const confirm = $("#confirm-modal").$("button=Delete instance");
		await confirm.waitForClickable();
		await confirm.click();

		await expect($("#add-page-view")).toBeDisplayed();
		await expect($("#add-page-view")).toHaveText(
			expect.stringContaining("Add Defguard items"),
		);
	});

	it("updates the instance with a valid token", async () => {
		const locationName = $(".overview-location-card .location-name");
		const renamed = `${locationSpec().name}-renamed`;
		await expect(locationName).toHaveText(locationSpec().name);
		await updateTestNetwork(core, { name: renamed });

		await submitUpdateInstanceForm(
			await core.startDesktopConfiguration(fixture.username),
		);

		await expect($(".snackbar").$("p=Instance updated.")).toBeDisplayed();
		await expect($("#update-instance-modal")).not.toBeDisplayed();
		await expect(locationName).toHaveText(renamed);
	});

	it("requires a token to update the instance", async () => {
		await submitUpdateInstanceForm("");

		await expect($("#update-instance-modal .field-error")).toHaveText(
			"Field is required.",
		);
		await closeUpdateInstanceModal();
	});

	it("rejects an invalid token when updating the instance", async () => {
		await submitUpdateInstanceForm("e2e-invalid-token");

		await expect($("#update-instance-modal .field-error")).toHaveText(
			"Invalid token.",
		);
		await closeUpdateInstanceModal();
	});
});
