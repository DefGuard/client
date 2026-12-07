import { $, expect } from "@wdio/globals";
import { resetInstances } from "../helpers/client.js";
import { connectAndPing, FULL_MFA_VIEW } from "../helpers/connection.js";
import {
	type CoreApi,
	type EnrollmentFixture,
	loggedInCoreApi,
} from "../helpers/coreApi.js";
import {
	enrollWithTotp,
	finishEnrollment,
	refreshInstanceConfiguration,
	setPassword,
	submitAddInstanceForm,
} from "../helpers/enrollment.js";
import { updateTestNetwork } from "../helpers/locationSpec.js";

describe("reenrollment", () => {
	let core: CoreApi;
	let fixture: EnrollmentFixture | undefined;

	beforeEach(async () => {
		fixture = undefined;
		core = await loggedInCoreApi();
	});

	afterEach(async () => {
		await resetInstances();
		if (fixture?.ephemeral) {
			await core.deleteUser(fixture.username);
		}
	});

	it("keeps the TOTP secret when MFA is not required on re-enrollment", async () => {
		await updateTestNetwork(core, { mfa_enabled: true });
		fixture = await core.createEnrollmentFixture();
		const secret = await enrollWithTotp(core, fixture);
		await resetInstances();
		await updateTestNetwork(core, { mfa_enabled: false });

		const reenrollment = await core.startEnrollment(fixture.username, false);
		await submitAddInstanceForm(
			reenrollment.enrollmentUrl,
			reenrollment.enrollmentToken,
			"e2e-reenrolled-device",
		);
		await expect($("#welcome-step")).toBeDisplayed();
		await setPassword();
		await expect($("#mfa-configuration-step")).not.toBeDisplayed();
		await finishEnrollment();

		await updateTestNetwork(core, { mfa_enabled: true });
		await refreshInstanceConfiguration(
			await core.startDesktopConfiguration(fixture.username),
		);
		await connectAndPing(FULL_MFA_VIEW, secret);
	});
});
