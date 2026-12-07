import { $, expect } from "@wdio/globals";
import { resetInstances } from "../helpers/client.js";
import {
	connectAndPing,
	disconnect,
	FULL_MFA_VIEW,
	TRAY_MFA_VIEW,
} from "../helpers/connection.js";
import {
	type CoreApi,
	type EnrollmentFixture,
	loggedInCoreApi,
	proxyUrl,
} from "../helpers/coreApi.js";
import {
	addInstance,
	enrollWithTotp,
	finishEnrollment,
	setPassword,
	submitAddInstanceForm,
} from "../helpers/enrollment.js";
import { updateTestNetwork } from "../helpers/locationSpec.js";
import { totpCode } from "../helpers/totp.js";
import { canPingGateway } from "../helpers/tunnel.js";
import { switchToTrayView } from "../helpers/windows.js";
import { generateWireguardKeys } from "../helpers/wireguard.js";

describe("enrollment", () => {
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

	it("enrolls a user without MFA and connects from the full and tray views", async () => {
		fixture = await core.createEnrollmentFixture();

		await addInstance(fixture);
		await setPassword();
		await expect($("#mfa-configuration-step")).not.toBeDisplayed();
		await finishEnrollment();

		await connectAndPing(FULL_MFA_VIEW);
		await disconnect();

		await switchToTrayView();
		await connectAndPing(TRAY_MFA_VIEW);
	});

	it("enrolls a user with TOTP MFA and connects from the full and tray views", async () => {
		await updateTestNetwork(core, { mfa_enabled: true });
		fixture = await core.createEnrollmentFixture();
		const secret = await enrollWithTotp(core, fixture);

		await connectAndPing(FULL_MFA_VIEW, secret);
		await disconnect();

		await switchToTrayView();
		await connectAndPing(TRAY_MFA_VIEW, secret);
	});

	it("rejects a device name the user already has", async () => {
		fixture = await core.createEnrollmentFixture();
		const takenName = "e2e-taken-device";
		await core.addUserDevice(
			takenName,
			generateWireguardKeys().publicKey,
			fixture.username,
		);

		await submitAddInstanceForm(
			fixture.enrollmentUrl,
			fixture.enrollmentToken,
			takenName,
		);

		await expect($("#add-instance-view .field-error")).toHaveText(
			"Name already used.",
		);
	});

	it("rejects an invalid enrollment token", async () => {
		await submitAddInstanceForm(proxyUrl(), "e2e-invalid-token");

		await expect($("#add-instance-view .field-error")).toHaveText(
			"Invalid token.",
		);
	});

	it("rejects a wrong TOTP code and keeps the location disconnected", async () => {
		await updateTestNetwork(core, { mfa_enabled: true });
		fixture = await core.createEnrollmentFixture();
		const secret = await enrollWithTotp(core, fixture);

		const connect = $(".connect-button");
		await connect.waitForClickable();
		await connect.click();
		const view = $(FULL_MFA_VIEW);
		await view.waitForDisplayed();
		const validCode = totpCode(secret);
		const wrongCode = `${validCode.slice(0, 5)}${(Number(validCode[5]) + 1) % 10}`;
		const codeInput = view.$(".code-input input");
		await codeInput.click();
		await codeInput.setValue(wrongCode);
		const error = view.$(".field-error");
		const shownWithoutVerify = await error
			.waitForDisplayed({ timeout: 6_000 })
			.catch(() => false);
		if (!shownWithoutVerify) {
			await view.$("button=Verify").click();
		}
		await expect(error).toHaveText("Invalid code");

		await $("#connect-modal .modal-header .icon-button").click();
		await expect($("#connect-modal")).not.toBeDisplayed();
		await expect($(".connect-button.disconnected")).toBeDisplayed();
		expect(await canPingGateway()).toBe(false);
	});
});
