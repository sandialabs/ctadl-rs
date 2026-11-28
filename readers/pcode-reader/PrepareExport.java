/* ###
 * Fixes the prototypes the decompiler cannot infer from a stripped binary, before
 * ExportPcode.java decompiles it. ctadl runs it after auto-analysis of a binary it imported,
 * never on a project or server program, which belong to the user.
 *
 * The decompiler infers a function's parameters from the registers it reads before writing them,
 * and its return value from what its callers use. Neither works for a JNI implementation: the JVM
 * calls it, so nothing in the library uses its return value, and it often ignores its `JNIEnv *`,
 * its `jclass`, or an argument it receives only to keep a Java object alive. Its parameters and
 * return value then vanish from the export, and with them every flow through them.
 *
 * Three steps, in this order:
 *
 * 1. AArch64 only: mark variadic functions variadic. A variadic function's prologue spills the
 *    argument registers after its fixed ones, x_k..x7, to its va_list save area, which reads all
 *    of them. In a stripped library nothing says the function is variadic, so the decompiler
 *    takes those reads as k..7 fixed parameters.
 * 2. AArch64 only: run the Decompiler Parameter ID analyzer once, which commits the parameters
 *    and return value the decompiler infers to every function. A call site's arguments come from
 *    its callee's committed prototype, so this is what passes a tail-called helper all of its
 *    arguments. Without step 1 it is wrong: it commits a variadic function's spills as eight
 *    parameters, and every caller that has not written x1..x7 before the call then reads them too,
 *    and so on up the call graph -- in a C++ library, through abort_message, std::terminate,
 *    __cxa_throw and operator new to hundreds of functions. Other architectures spill variadic
 *    registers in their own ways, which step 1 does not recognize, so neither step runs there.
 * 3. Give each function a RegisterNatives table binds the prototype its JNI descriptor implies:
 *    (JNIEnv *, jobject or jclass, declared parameters...) -> declared return. ctadl recovers the
 *    tables from the ELF before Ghidra runs and passes them in the file named by the one script
 *    argument, "-" for none. See ctadl_pcode::jni_registry::ghidra_signatures for its format.
 *
 * Every signature this changes is at SourceType.IMPORTED (variadic) or USER_DEFINED (JNI), above
 * Parameter ID's clear level, so a later step never undoes an earlier one.
 */
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

import ghidra.app.cmd.function.ApplyFunctionSignatureCmd;
import ghidra.app.cmd.function.FunctionRenameOption;
import ghidra.app.plugin.core.analysis.AutoAnalysisManager;
import ghidra.app.script.GhidraScript;
import ghidra.app.services.Analyzer;
import ghidra.program.model.address.Address;
import ghidra.program.model.data.*;
import ghidra.program.model.lang.Register;
import ghidra.program.model.listing.*;
import ghidra.program.model.listing.Function.FunctionUpdateType;
import ghidra.program.model.symbol.SourceType;

public class PrepareExport extends GhidraScript {
	private static final String PARAMETER_ID = "Decompiler Parameter ID";
	/** How many instructions from a function's entry a va_list save area is looked for in. */
	private static final int PROLOGUE = 48;

	@Override
	public void run() throws Exception {
		String signatures = getScriptArgs().length > 0 ? getScriptArgs()[0] : "-";
		boolean aarch64 =
			currentProgram.getLanguage().getProcessor().toString().equals("AARCH64");
		if (aarch64) {
			println("PrepareExport: " + markVariadic() + " function(s) marked variadic");
			runParameterId();
		}
		if (!signatures.equals("-")) {
			applyJniSignatures(Files.readAllLines(Path.of(signatures)));
		}
	}

	/** Marks every function whose prologue spills a va_list save area variadic. */
	private int markVariadic() throws Exception {
		int marked = 0;
		for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
			if (f.isThunk() || f.isExternal() || f.hasVarArgs() ||
				f.getSignatureSource().isHigherPriorityThan(SourceType.ANALYSIS)) {
				continue;
			}
			int fixed = spilledFrom(f);
			if (fixed < 0) {
				continue;
			}
			Parameter[] params = new Parameter[fixed];
			for (int i = 0; i < fixed; i++) {
				params[i] = new ParameterImpl("param_" + (i + 1), Undefined8DataType.dataType,
					currentProgram);
			}
			f.replaceParameters(FunctionUpdateType.DYNAMIC_STORAGE_FORMAL_PARAMS, true,
				SourceType.IMPORTED, params);
			f.setVarArgs(true);
			f.setSignatureSource(SourceType.IMPORTED);
			marked++;
		}
		return marked;
	}

	/**
	 * The index k when f's prologue stores exactly x_k..x7 to the stack, each before writing it, for
	 * some 1 <= k <= 6; otherwise -1. k = 0 would be a function with no fixed parameter, which C
	 * does not allow, and a lone x7 spill is register pressure rather than a save area.
	 */
	private int spilledFrom(Function f) {
		Set<Integer> written = new HashSet<>();
		Set<Integer> spilled = new HashSet<>();
		Instruction insn = getInstructionAt(f.getEntryPoint());
		for (int n = 0; insn != null && n < PROLOGUE; n++, insn = insn.getNext()) {
			if (!f.getBody().contains(insn.getAddress()) || insn.getFlowType().isCall() ||
				insn.getFlowType().isJump() || insn.getFlowType().isTerminal()) {
				break;
			}
			String mnemonic = insn.getMnemonicString();
			boolean store = mnemonic.equals("str") || mnemonic.equals("stp");
			String text = insn.toString();
			if (store && (text.contains("[sp") || text.contains("[x29"))) {
				for (int op = 0; op < (mnemonic.equals("stp") ? 2 : 1); op++) {
					int x = argumentRegister(insn.getRegister(op));
					if (x >= 0 && !written.contains(x)) {
						spilled.add(x);
					}
				}
			}
			for (Object result : insn.getResultObjects()) {
				if (result instanceof Register r) {
					int x = argumentRegister(r.getBaseRegister());
					if (x >= 0) {
						written.add(x);
					}
				}
			}
		}
		if (!spilled.contains(7)) {
			return -1;
		}
		int k = 7;
		while (k > 0 && spilled.contains(k - 1)) {
			k--;
		}
		return k >= 1 && k <= 6 && spilled.size() == 8 - k ? k : -1;
	}

	/** n for the argument register xn, 0 <= n <= 7; -1 for any other register or none. */
	private static int argumentRegister(Register r) {
		if (r == null) {
			return -1;
		}
		String name = r.getName();
		return name.length() == 2 && name.charAt(0) == 'x' && name.charAt(1) >= '0' &&
			name.charAt(1) <= '7' ? name.charAt(1) - '0' : -1;
	}

	/** Runs Decompiler Parameter ID once over all of the program's code, and waits for it. */
	private void runParameterId() throws Exception {
		AutoAnalysisManager mgr = AutoAnalysisManager.getAnalysisManager(currentProgram);
		Analyzer analyzer = mgr.getAnalyzer(PARAMETER_ID);
		if (analyzer == null) {
			throw new IllegalStateException("CTADL export error: no '" + PARAMETER_ID +
				"' analyzer in this Ghidra");
		}
		mgr.scheduleOneTimeAnalysis(analyzer, currentProgram.getMemory().getExecuteSet());
		mgr.startAnalysis(monitor);
		println("PrepareExport: ran " + PARAMETER_ID);
	}

	/**
	 * Applies each line of the signature file: a function's offset from the image base in hex, the
	 * offset of the function a branch veneer there jumps to or "-", the return type, the
	 * comma-separated parameter types, and the method it implements, for the log. A type is one of
	 * ptr, bool, byte, char, short, int, long, float, double, or void (the return type only).
	 */
	private void applyJniSignatures(List<String> lines) throws Exception {
		Address base = currentProgram.getImageBase();
		int applied = 0;
		int missing = 0;
		for (String line : lines) {
			if (line.isBlank()) {
				continue;
			}
			String[] cols = line.split("\t", -1);
			Function f = getFunctionAt(base.add(Long.parseUnsignedLong(cols[0], 16)));
			if (f == null && !cols[1].equals("-")) {
				f = getFunctionAt(base.add(Long.parseUnsignedLong(cols[1], 16)));
			}
			if (f == null) {
				printerr("PrepareExport: no function for " + cols[4] + " at offset " + cols[0]);
				missing++;
				continue;
			}
			FunctionDefinitionDataType def = new FunctionDefinitionDataType(f.getName());
			String[] types = cols[3].split(",");
			ParameterDefinition[] params = new ParameterDefinition[types.length];
			for (int i = 0; i < types.length; i++) {
				params[i] = new ParameterDefinitionImpl("p" + i, type(types[i]), null);
			}
			def.setArguments(params);
			def.setReturnType(type(cols[2]));
			ApplyFunctionSignatureCmd cmd = new ApplyFunctionSignatureCmd(f.getEntryPoint(), def,
				SourceType.USER_DEFINED, true, FunctionRenameOption.NO_CHANGE);
			if (!cmd.applyTo(currentProgram, monitor)) {
				throw new IllegalStateException("CTADL export error: cannot apply the JNI " +
					"signature of " + cols[4] + " to " + f.getName() + ": " + cmd.getStatusMsg());
			}
			applied++;
		}
		println("PrepareExport: applied " + applied + " JNI signature(s), " + missing +
			" with no function");
	}

	private static DataType type(String name) {
		return switch (name) {
			case "ptr" -> PointerDataType.dataType;
			case "bool" -> UnsignedCharDataType.dataType;
			case "byte" -> SignedCharDataType.dataType;
			case "char" -> UnsignedShortDataType.dataType;
			case "short" -> ShortDataType.dataType;
			case "int" -> IntegerDataType.dataType;
			case "long" -> LongLongDataType.dataType;
			case "float" -> FloatDataType.dataType;
			case "double" -> DoubleDataType.dataType;
			case "void" -> VoidDataType.dataType;
			default -> throw new IllegalArgumentException(
				"CTADL export error: unknown JNI signature type '" + name + "'");
		};
	}
}
